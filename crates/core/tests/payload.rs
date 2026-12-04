use ootle_byte_type::ToByteType;
use ootle_gov_core::{
    Network,
    action::{GOVERNANCE_COMPONENT, GovernanceAction},
    armor,
    builder::{ProposalParams, build_unsigned},
    error::PayloadError,
    payload::{Payload, ProposalV1, SignatureV1},
};
use tari_crypto::{
    keys::{PublicKey, SecretKey},
    ristretto::{RistrettoPublicKey, RistrettoSchnorr, RistrettoSecretKey},
};
use tari_ootle_common_types::InputDeclaration;
use tari_ootle_transaction::{TransactionSignature, UnsignedTransaction};
use tari_template_lib_types::{
    Amount,
    ComponentAddress,
    crypto::{RistrettoPublicKeyBytes, SchnorrSignatureBytes},
};

struct Member {
    secret: RistrettoSecretKey,
    public: RistrettoPublicKeyBytes,
}

fn member(seed: u8) -> Member {
    let secret = RistrettoSecretKey::from_uniform_bytes(&[seed; 64]).unwrap();
    let public = RistrettoPublicKey::from_secret_key(&secret).to_byte_type();
    Member { secret, public }
}

fn fee_account() -> ComponentAddress {
    format!("component_{}", "ab".repeat(32)).parse().unwrap()
}

fn unsigned_tx() -> UnsignedTransaction {
    build_unsigned(&ProposalParams {
        network: Network::LocalNet,
        action: GovernanceAction::set_burn_rate(700, 100).unwrap(),
        fee_account: fee_account(),
        max_fee: Amount::new(10_000_000),
        seal_signer_authorized: true,
        nonce: 42,
    })
    .unwrap()
    .with_inputs([
        InputDeclaration::write(GOVERNANCE_COMPONENT),
        InputDeclaration::write(fee_account()),
    ])
}

#[test]
fn proposal_with_off_curve_or_identity_seal_key_is_refused() {
    let identity_proposal = ProposalV1 {
        unsigned: unsigned_tx(),
        seal_public_key: RistrettoPublicKeyBytes::zero(),
        memo: "Valid memo".to_string(),
    };
    let armored_identity = armor::encode(&Payload::ProposalV1(identity_proposal));
    assert!(
        matches!(armor::decode(&armored_identity), Err(PayloadError::Decode(_))),
        "identity seal_public_key must be rejected on decode"
    );

    let off_curve_proposal = ProposalV1 {
        unsigned: unsigned_tx(),
        seal_public_key: RistrettoPublicKeyBytes::from_bytes(&[0xff; 32]).unwrap(),
        memo: "Valid memo".to_string(),
    };
    let armored_off_curve = armor::encode(&Payload::ProposalV1(off_curve_proposal));
    assert!(
        matches!(armor::decode(&armored_off_curve), Err(PayloadError::Decode(_))),
        "off-curve seal_public_key must be rejected on decode"
    );
}

#[test]
fn forged_or_corrupted_signature_payload_is_refused_on_decode() {
    let proposer = member(1);
    let alice = member(2);
    let mallory = member(9);
    let proposal = ProposalV1 {
        unsigned: unsigned_tx(),
        seal_public_key: proposer.public,
        memo: "Raise burn rate".to_string(),
    };
    let message_hash = proposal.message_hash();

    // Mallory signs the proposal, then swaps the claimed signer public key to Alice.
    let mallory_sig = TransactionSignature::sign(&mallory.secret, &proposal.seal_public_key, &proposal.unsigned);
    let forged = SignatureV1 {
        message_hash,
        signature: TransactionSignature::new(alice.public, *mallory_sig.signature()),
    };
    let armored_forged = armor::encode(&Payload::SignatureV1(forged));
    assert!(
        matches!(armor::decode(&armored_forged), Err(PayloadError::Decode(_))),
        "forged SignatureV1 must not decode as a valid signature block"
    );

    // Identity public key forgery (`s*G == R` under `P = 0`).
    let nonce_sk = RistrettoSecretKey::from_uniform_bytes(&[7u8; 64]).unwrap();
    let nonce_pk = RistrettoPublicKey::from_secret_key(&nonce_sk);
    let identity_sig = SignatureV1 {
        message_hash,
        signature: TransactionSignature::new(
            RistrettoPublicKeyBytes::zero(),
            RistrettoSchnorr::new(nonce_pk, nonce_sk).to_byte_type(),
        ),
    };
    let armored_identity = armor::encode(&Payload::SignatureV1(identity_sig));
    assert!(
        matches!(armor::decode(&armored_identity), Err(PayloadError::Decode(_))),
        "identity signer SignatureV1 must be rejected on decode"
    );

    // Non-canonical Schnorr signature bytes.
    let bad_bytes_sig = SignatureV1 {
        message_hash,
        signature: TransactionSignature::new(alice.public, SchnorrSignatureBytes::from_bytes(&[0xff; 64]).unwrap()),
    };
    let armored_bad_bytes = armor::encode(&Payload::SignatureV1(bad_bytes_sig));
    assert!(
        matches!(armor::decode(&armored_bad_bytes), Err(PayloadError::Decode(_))),
        "non-canonical Schnorr signature bytes must be rejected on decode"
    );
}

#[test]
fn proposal_memo_with_control_or_bidi_override_chars_is_refused() {
    let proposer = member(1);
    for hostile_memo in [
        "Routine update\x1b[3A\rAction      Set burn rate to 0.00%",
        "Line one\nAction      Set burn rate to 0.00%",
        "Carriage\rAction      Set burn rate to 0.00%",
        "Embedded\0nul",
        "Spoofed \u{202E}txet",
        "Isolate \u{2066}override\u{2069}",
    ] {
        let proposal = ProposalV1 {
            unsigned: unsigned_tx(),
            seal_public_key: proposer.public,
            memo: hostile_memo.to_string(),
        };
        let text = armor::encode(&Payload::ProposalV1(proposal));
        assert!(
            matches!(armor::decode(&text), Err(PayloadError::Decode(_))),
            "hostile memo {hostile_memo:?} must be rejected on decode"
        );
    }
}

#[test]
fn non_canonical_extra_elements_or_indefinite_cbor_containers_are_refused() {
    let proposer = member(1);
    let alice = member(2);
    let proposal = ProposalV1 {
        unsigned: unsigned_tx(),
        seal_public_key: proposer.public,
        memo: "Clean memo".to_string(),
    };

    // 1. Extra trailing element inside ProposalV1's CBOR array: [0, [[unsigned, seal_pk, memo, "smuggled"]]]
    let mut extra_proposal_field = Vec::new();
    {
        let mut enc = minicbor::Encoder::new(&mut extra_proposal_field);
        enc.array(2).unwrap().i64(0).unwrap();
        enc.array(1).unwrap();
        enc.array(4).unwrap();
        enc.encode(&proposal.unsigned).unwrap();
        enc.encode(proposal.seal_public_key).unwrap();
        enc.str(&proposal.memo).unwrap();
        enc.str("smuggled-unauthenticated-field").unwrap();
    }
    assert!(
        tari_bor::decode::<Payload>(&extra_proposal_field).is_err(),
        "extra array element inside ProposalV1 must be rejected"
    );

    // 2. Extra trailing element inside Payload variant wrapper: [0, [proposal, "smuggled"]]
    let mut extra_variant_field = Vec::new();
    {
        let mut enc = minicbor::Encoder::new(&mut extra_variant_field);
        enc.array(2).unwrap().i64(0).unwrap();
        enc.array(2).unwrap();
        enc.encode(&proposal).unwrap();
        enc.str("smuggled-variant-field").unwrap();
    }
    assert!(
        tari_bor::decode::<Payload>(&extra_variant_field).is_err(),
        "extra array element inside Payload variant tuple must be rejected"
    );

    // 3. Extra trailing element inside SignatureV1's CBOR array: [1, [[message_hash, sig, "smuggled"]]]
    let message_hash = proposal.message_hash();
    let sig = TransactionSignature::sign(&alice.secret, &proposal.seal_public_key, &proposal.unsigned);
    let mut extra_sig_field = Vec::new();
    {
        let mut enc = minicbor::Encoder::new(&mut extra_sig_field);
        enc.array(2).unwrap().i64(1).unwrap();
        enc.array(1).unwrap();
        enc.array(3).unwrap();
        enc.bytes(&message_hash).unwrap();
        enc.encode(&sig).unwrap();
        enc.str("smuggled-sig-field").unwrap();
    }
    assert!(
        tari_bor::decode::<Payload>(&extra_sig_field).is_err(),
        "extra array element inside SignatureV1 must be rejected"
    );

    // 4. Indefinite-length CBOR array for ProposalV1: [0, [begin_array unsigned, seal_pk, memo end]]
    let mut indefinite_proposal = Vec::new();
    {
        let mut enc = minicbor::Encoder::new(&mut indefinite_proposal);
        enc.array(2).unwrap().i64(0).unwrap();
        enc.array(1).unwrap();
        enc.begin_array().unwrap();
        enc.encode(&proposal.unsigned).unwrap();
        enc.encode(proposal.seal_public_key).unwrap();
        enc.str(&proposal.memo).unwrap();
        enc.end().unwrap();
    }
    assert!(
        tari_bor::decode::<Payload>(&indefinite_proposal).is_err(),
        "indefinite-length CBOR array inside ProposalV1 must be rejected"
    );
}
