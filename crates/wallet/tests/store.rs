use ootle_byte_type::ToByteType;
use ootle_gov_core::{
    Network,
    action::{GOVERNANCE_COMPONENT, GovernanceAction},
    armor,
    builder::{ProposalParams, build_unsigned},
    council::Council,
    error::SignatureError,
    payload::{Payload, ProposalV1, SignatureV1},
};
use ootle_gov_wallet::{
    key_ref::parse_key_id,
    store::{AddSignatureError, ProposalRecord, Store},
};
use tari_crypto::{
    keys::{PublicKey, SecretKey},
    ristretto::{RistrettoPublicKey, RistrettoSecretKey},
};
use tari_ootle_common_types::InputDeclaration;
use tari_ootle_transaction::TransactionSignature;
use tari_template_lib_types::{Amount, ComponentAddress, crypto::RistrettoPublicKeyBytes};

fn key(seed: u8) -> (RistrettoSecretKey, RistrettoPublicKeyBytes) {
    let secret = RistrettoSecretKey::from_uniform_bytes(&[seed; 64]).unwrap();
    let public = RistrettoPublicKey::from_secret_key(&secret).to_byte_type();
    (secret, public)
}

fn record(seal: RistrettoPublicKeyBytes) -> ProposalRecord {
    let fee_account: ComponentAddress = format!("component_{}", "ab".repeat(32)).parse().unwrap();
    let unsigned = build_unsigned(&ProposalParams {
        network: Network::LocalNet,
        action: GovernanceAction::set_burn_rate(700, 100).unwrap(),
        fee_account,
        max_fee: Amount::new(10_000_000),
        seal_signer_authorized: true,
        nonce: 1,
    })
    .unwrap()
    .with_inputs([
        InputDeclaration::write(GOVERNANCE_COMPONENT),
        InputDeclaration::write(fee_account),
    ]);
    ProposalRecord {
        proposal: armor::encode(&Payload::ProposalV1(ProposalV1 {
            unsigned,
            seal_public_key: seal,
            memo: String::new(),
        })),
        seal_key_id: parse_key_id("account/0").unwrap(),
        council_key_id: None,
        council_public_key: None,
        signatures: Vec::new(),
        transaction_request_id: None,
        transaction_id: None,
        outcome: None,
        created_at: 1,
    }
}

fn co_sign(record: &ProposalRecord, secret: &RistrettoSecretKey) -> String {
    let proposal = record.decode_proposal().unwrap();
    armor::encode(&Payload::SignatureV1(SignatureV1 {
        message_hash: proposal.message_hash(),
        signature: TransactionSignature::sign(secret, &proposal.seal_public_key, &proposal.unsigned),
    }))
}

#[test]
fn collected_signatures_count_toward_the_threshold_once_each() {
    let (_, proposer) = key(1);
    let (alice_secret, alice) = key(2);
    let (bob_secret, bob) = key(3);
    let council = Council {
        threshold: 3,
        members: vec![proposer, alice, bob],
    };
    let mut record = record(proposer);
    let summary = record.decode_proposal().unwrap().inspect().unwrap();

    assert_eq!(record.approvals(&summary, &council).unwrap(), 1);

    record
        .add_signature(&co_sign(&record, &alice_secret), &summary, &council)
        .unwrap();
    assert_eq!(record.approvals(&summary, &council).unwrap(), 2);

    let again = record.add_signature(&co_sign(&record, &alice_secret), &summary, &council);
    assert!(matches!(
        again,
        Err(AddSignatureError::Signature(SignatureError::Duplicate(_)))
    ));

    record
        .add_signature(&co_sign(&record, &bob_secret), &summary, &council)
        .unwrap();
    assert_eq!(record.approvals(&summary, &council).unwrap(), 3);
}

#[test]
fn records_survive_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let (_, proposer) = key(1);
    let (alice_secret, alice) = key(2);
    let council = Council {
        threshold: 2,
        members: vec![proposer, alice],
    };
    let mut record = record(proposer);
    let summary = record.decode_proposal().unwrap().inspect().unwrap();
    record
        .add_signature(&co_sign(&record, &alice_secret), &summary, &council)
        .unwrap();

    Store::open(dir.path()).unwrap().save_proposal(&record).unwrap();
    let loaded = Store::open(dir.path()).unwrap().proposals().unwrap();

    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].proposal, record.proposal);
    assert_eq!(loaded[0].approvals(&summary, &council).unwrap(), 2);
}

#[test]
fn stored_forged_or_foreign_signatures_are_rejected() {
    let (_, proposer) = key(1);
    let (alice_secret, alice) = key(2);
    let (mallory_secret, _) = key(9);
    let council = Council {
        threshold: 2,
        members: vec![proposer, alice],
    };
    let base = record(proposer);
    let summary = base.decode_proposal().unwrap().inspect().unwrap();

    // A signature over a different proposal (nonce = 2) stored in `base.signatures` must fail.
    let fee_account: ComponentAddress = format!("component_{}", "ab".repeat(32)).parse().unwrap();
    let other_unsigned = build_unsigned(&ProposalParams {
        network: Network::LocalNet,
        action: GovernanceAction::set_burn_rate(700, 100).unwrap(),
        fee_account,
        max_fee: Amount::new(10_000_000),
        seal_signer_authorized: true,
        nonce: 2,
    })
    .unwrap()
    .with_inputs([
        InputDeclaration::write(GOVERNANCE_COMPONENT),
        InputDeclaration::write(fee_account),
    ]);
    let other_proposal = ProposalV1 {
        unsigned: other_unsigned,
        seal_public_key: proposer,
        memo: String::new(),
    };
    let foreign_sig = armor::encode(&Payload::SignatureV1(SignatureV1 {
        message_hash: other_proposal.message_hash(),
        signature: TransactionSignature::sign(&alice_secret, &proposer, &other_proposal.unsigned),
    }));
    let mut with_foreign = base.clone();
    with_foreign.signatures.push(foreign_sig);
    assert!(with_foreign.decode_signatures().is_err());
    assert!(with_foreign.approvals(&summary, &council).is_err());

    // A forged SignatureV1 claiming `alice` as public key with `mallory`'s signature bytes must fail.
    let proposal = base.decode_proposal().unwrap();
    let mallory_sig = TransactionSignature::sign(&mallory_secret, &proposer, &proposal.unsigned);
    let forged = SignatureV1 {
        message_hash: proposal.message_hash(),
        signature: TransactionSignature::new(alice, *mallory_sig.signature()),
    };
    let mut with_forged = base.clone();
    with_forged
        .signatures
        .push(armor::encode(&Payload::SignatureV1(forged)));
    assert!(with_forged.decode_signatures().is_err());
    assert!(with_forged.approvals(&summary, &council).is_err());

    // Passing a summary from another proposal to `approvals` or `add_signature` must fail.
    let other_summary = other_proposal.inspect().unwrap();
    assert!(base.approvals(&other_summary, &council).is_err());
    let mut target = base;
    let valid_for_other = armor::encode(&Payload::SignatureV1(SignatureV1 {
        message_hash: other_proposal.message_hash(),
        signature: TransactionSignature::sign(&alice_secret, &proposer, &other_proposal.unsigned),
    }));
    assert!(matches!(
        target.add_signature(&valid_for_other, &other_summary, &council),
        Err(AddSignatureError::Signature(SignatureError::WrongProposal(_)))
    ));
}

#[test]
fn own_signers_requires_distinct_bound_council_key_id() {
    let (_, seal_non_member) = key(10);
    let (_, alice) = key(2);
    let (_, bob) = key(3);
    let council = Council {
        threshold: 2,
        members: vec![alice, bob],
    };

    // Dangling `council_public_key` with `council_key_id: None` will not sign at submission.
    let mut missing_id = record(seal_non_member);
    missing_id.council_key_id = None;
    missing_id.council_public_key = Some(alice);
    let summary = missing_id.decode_proposal().unwrap().inspect().unwrap();
    assert_eq!(missing_id.approvals(&summary, &council).unwrap(), 0);

    // `council_key_id == Some(seal_key_id)` claiming a different `council_public_key` will only sign with
    // `seal_key_id`.
    let mut mismatched_same_id = record(seal_non_member);
    mismatched_same_id.council_key_id = Some(mismatched_same_id.seal_key_id);
    mismatched_same_id.council_public_key = Some(alice);
    assert_eq!(mismatched_same_id.approvals(&summary, &council).unwrap(), 0);

    // A distinct `council_key_id` counts its `council_public_key` once.
    let mut distinct_id = record(seal_non_member);
    distinct_id.council_key_id = Some(parse_key_id("account/1").unwrap());
    distinct_id.council_public_key = Some(alice);
    assert_eq!(distinct_id.approvals(&summary, &council).unwrap(), 1);
}

#[test]
fn store_overwrites_cleanly_and_orders_same_second_records_deterministically() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let (_, proposer) = key(1);
    let (alice_secret, alice) = key(2);
    let (bob_secret, bob) = key(3);
    let council = Council {
        threshold: 3,
        members: vec![proposer, alice, bob],
    };

    let mut updated = record(proposer);
    let summary = updated.decode_proposal().unwrap().inspect().unwrap();
    store.save_proposal(&updated).unwrap();
    updated
        .add_signature(&co_sign(&updated, &alice_secret), &summary, &council)
        .unwrap();
    store.save_proposal(&updated).unwrap();
    updated
        .add_signature(&co_sign(&updated, &bob_secret), &summary, &council)
        .unwrap();
    store.save_proposal(&updated).unwrap();

    let mut second = record(alice);
    second.created_at = updated.created_at;
    let mut third = record(bob);
    third.created_at = updated.created_at;

    std::thread::scope(|scope| {
        for candidate in [&second, &third] {
            let store = store.clone();
            scope.spawn(move || {
                store.save_proposal(candidate).unwrap();
            });
        }
    });

    // No leftover `.tmp` files remain in `proposals/`.
    for entry in std::fs::read_dir(dir.path().join("proposals")).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        assert!(!name.ends_with(".tmp"), "unexpected leftover temp file: {name}");
    }

    let first_read: Vec<String> = store
        .proposals()
        .unwrap()
        .into_iter()
        .map(|r| r.fingerprint_hex().unwrap())
        .collect();
    let second_read: Vec<String> = store
        .proposals()
        .unwrap()
        .into_iter()
        .map(|r| r.fingerprint_hex().unwrap())
        .collect();
    assert_eq!(first_read.len(), 3);
    assert_eq!(first_read, second_read);
}
