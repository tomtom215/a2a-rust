// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Multi-certificate `x5c` chain validation tests: intermediate/root validity
//! windows, issuer/subject DN chaining, `BasicConstraints` (`ca`,
//! `pathLenConstraint`), `KeyUsage` (`keyCertSign`), cryptographic signature
//! verification across ES256 and Ed25519 chains, and chain length bounds.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, IsCa, Issuer, KeyPair,
    KeyUsagePurpose, PKCS_ECDSA_P256_SHA256, PKCS_ECDSA_P384_SHA384, PKCS_ED25519,
    SignatureAlgorithm, date_time_ymd,
};

use super::admits;
use crate::signing::keys::VerifyingKey;

fn secs(y: i32) -> u64 {
    u64::try_from(date_time_ymd(y, 1, 1).unix_timestamp()).unwrap()
}

fn during() -> u64 {
    secs(2026) + 180 * 86_400
}

fn ca_params(cn: &str, from: i32, to: i32, bc: BasicConstraints) -> CertificateParams {
    let mut p = CertificateParams::new(vec![]).unwrap();
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, cn);
    p.distinguished_name = dn;
    p.is_ca = IsCa::Ca(bc);
    p.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    p.not_before = date_time_ymd(from, 1, 1);
    p.not_after = date_time_ymd(to, 1, 1);
    p
}

fn leaf_params(cn: &str, from: i32, to: i32) -> CertificateParams {
    let mut p = CertificateParams::new(vec!["agent.example".to_owned()]).unwrap();
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, cn);
    p.distinguished_name = dn;
    p.is_ca = IsCa::NoCa;
    p.not_before = date_time_ymd(from, 1, 1);
    p.not_after = date_time_ymd(to, 1, 1);
    p
}

fn make_key(alg: &'static SignatureAlgorithm, jwk_alg: &str) -> (KeyPair, VerifyingKey) {
    let pair = KeyPair::generate_for(alg).unwrap();
    let key = VerifyingKey::from_bytes(jwk_alg, pair.public_key_raw()).unwrap();
    (pair, key)
}

#[test]
fn valid_two_and_three_cert_chains_are_admitted() {
    for (alg, jwk_alg) in [(&PKCS_ECDSA_P256_SHA256, "ES256"), (&PKCS_ED25519, "EdDSA")] {
        let root_key = KeyPair::generate_for(alg).unwrap();
        let root_p = ca_params("Root CA", 2025, 2030, BasicConstraints::Constrained(1));
        let root_cert = root_p.self_signed(&root_key).unwrap();
        let root_issuer = Issuer::new(root_p, root_key);

        let inter_key = KeyPair::generate_for(alg).unwrap();
        let inter_p = ca_params("Inter CA", 2025, 2029, BasicConstraints::Constrained(0));
        let inter_cert = inter_p.signed_by(&inter_key, &root_issuer).unwrap();
        let inter_issuer = Issuer::new(inter_p, inter_key);

        let (leaf_pair, leaf_vk) = make_key(alg, jwk_alg);
        let leaf_cert = leaf_params("Leaf", 2026, 2027)
            .signed_by(&leaf_pair, &inter_issuer)
            .unwrap();

        let two = [
            STANDARD.encode(leaf_cert.der()),
            STANDARD.encode(inter_cert.der()),
        ];
        assert!(admits(&two, &leaf_vk, during()), "{jwk_alg} 2-cert chain");

        let three = [
            STANDARD.encode(leaf_cert.der()),
            STANDARD.encode(inter_cert.der()),
            STANDARD.encode(root_cert.der()),
        ];
        assert!(admits(&three, &leaf_vk, during()), "{jwk_alg} 3-cert chain");
    }
}

#[test]
fn expired_or_not_yet_valid_intermediate_is_refused() {
    let inter_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
    let expired_p = ca_params("Expired Inter", 2020, 2025, BasicConstraints::Unconstrained);
    let expired_cert = expired_p.self_signed(&inter_key).unwrap();
    let expired_issuer = Issuer::new(expired_p, inter_key);

    let (leaf_pair, leaf_vk) = make_key(&PKCS_ECDSA_P256_SHA256, "ES256");
    let leaf_cert = leaf_params("Leaf", 2026, 2027)
        .signed_by(&leaf_pair, &expired_issuer)
        .unwrap();

    let chain = [
        STANDARD.encode(leaf_cert.der()),
        STANDARD.encode(expired_cert.der()),
    ];
    assert!(
        !admits(&chain, &leaf_vk, during()),
        "expired intermediate must be refused even when leaf is valid"
    );

    let future_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
    let future_p = ca_params("Future Inter", 2028, 2030, BasicConstraints::Unconstrained);
    let future_cert = future_p.self_signed(&future_key).unwrap();
    let future_issuer = Issuer::new(future_p, future_key);
    let leaf_cert2 = leaf_params("Leaf", 2026, 2027)
        .signed_by(&leaf_pair, &future_issuer)
        .unwrap();
    let chain2 = [
        STANDARD.encode(leaf_cert2.der()),
        STANDARD.encode(future_cert.der()),
    ];
    assert!(
        !admits(&chain2, &leaf_vk, during()),
        "not-yet-valid intermediate must be refused"
    );
}

#[test]
fn forged_issuer_signature_or_mismatched_issuer_is_refused() {
    let real_ca_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
    let real_ca_p = ca_params("Same CN", 2025, 2030, BasicConstraints::Unconstrained);
    let real_issuer = Issuer::new(real_ca_p, real_ca_key);

    // A different CA key sharing the same subject CN so DN matches, only the signature fails.
    let fake_ca_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
    let fake_ca_p = ca_params("Same CN", 2025, 2030, BasicConstraints::Unconstrained);
    let fake_ca_cert = fake_ca_p.self_signed(&fake_ca_key).unwrap();

    let (leaf_pair, leaf_vk) = make_key(&PKCS_ECDSA_P256_SHA256, "ES256");
    let leaf_cert = leaf_params("Leaf", 2026, 2027)
        .signed_by(&leaf_pair, &real_issuer)
        .unwrap();

    let forged = [
        STANDARD.encode(leaf_cert.der()),
        STANDARD.encode(fake_ca_cert.der()),
    ];
    assert!(
        !admits(&forged, &leaf_vk, during()),
        "wrong issuer key with matching DN must fail signature verification"
    );

    // Different CN (DN mismatch).
    let other_ca_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
    let other_ca_cert = ca_params("Other CA", 2025, 2030, BasicConstraints::Unconstrained)
        .self_signed(&other_ca_key)
        .unwrap();
    let mismatched = [
        STANDARD.encode(leaf_cert.der()),
        STANDARD.encode(other_ca_cert.der()),
    ];
    assert!(!admits(&mismatched, &leaf_vk, during()));
}

#[test]
fn non_ca_issuer_and_missing_key_cert_sign_are_refused() {
    // 1. Issuer without BasicConstraints CA=true.
    let non_ca_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
    let non_ca_p = leaf_params("Not A CA", 2025, 2030);
    let non_ca_cert = non_ca_p.self_signed(&non_ca_key).unwrap();
    let non_ca_issuer = Issuer::new(non_ca_p, non_ca_key);

    let (leaf_pair, leaf_vk) = make_key(&PKCS_ECDSA_P256_SHA256, "ES256");
    let leaf_cert = leaf_params("Leaf", 2026, 2027)
        .signed_by(&leaf_pair, &non_ca_issuer)
        .unwrap();
    assert!(
        !admits(
            &[
                STANDARD.encode(leaf_cert.der()),
                STANDARD.encode(non_ca_cert.der()),
            ],
            &leaf_vk,
            during()
        ),
        "issuer without CA:true must be refused"
    );

    // 2. CA issuer with KeyUsage lacking keyCertSign.
    let no_kcs_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
    let mut no_kcs_p = ca_params("No KCS CA", 2025, 2030, BasicConstraints::Unconstrained);
    no_kcs_p.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    let no_kcs_cert = no_kcs_p.self_signed(&no_kcs_key).unwrap();
    let no_kcs_issuer = Issuer::new(no_kcs_p, no_kcs_key);
    let leaf_cert2 = leaf_params("Leaf", 2026, 2027)
        .signed_by(&leaf_pair, &no_kcs_issuer)
        .unwrap();
    assert!(
        !admits(
            &[
                STANDARD.encode(leaf_cert2.der()),
                STANDARD.encode(no_kcs_cert.der()),
            ],
            &leaf_vk,
            during()
        ),
        "CA with KeyUsage lacking keyCertSign must be refused"
    );
}

#[test]
fn path_len_constraint_zero_allows_direct_leaf_and_refuses_intermediate() {
    let root_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
    let root_p = ca_params("Tight Root", 2025, 2030, BasicConstraints::Constrained(0));
    let root_cert = root_p.self_signed(&root_key).unwrap();
    let root_issuer = Issuer::new(root_p, root_key);

    let (leaf_pair, leaf_vk) = make_key(&PKCS_ECDSA_P256_SHA256, "ES256");
    let direct_leaf = leaf_params("Direct Leaf", 2026, 2027)
        .signed_by(&leaf_pair, &root_issuer)
        .unwrap();
    assert!(
        admits(
            &[
                STANDARD.encode(direct_leaf.der()),
                STANDARD.encode(root_cert.der()),
            ],
            &leaf_vk,
            during()
        ),
        "pathLenConstraint=0 permits signing an end-entity leaf directly"
    );

    let inter_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
    let inter_p = ca_params("Inter CA", 2025, 2029, BasicConstraints::Constrained(0));
    let inter_cert = inter_p.signed_by(&inter_key, &root_issuer).unwrap();
    let inter_issuer = Issuer::new(inter_p, inter_key);

    let leaf_under_inter = leaf_params("Leaf", 2026, 2027)
        .signed_by(&leaf_pair, &inter_issuer)
        .unwrap();
    assert!(
        !admits(
            &[
                STANDARD.encode(leaf_under_inter.der()),
                STANDARD.encode(inter_cert.der()),
                STANDARD.encode(root_cert.der()),
            ],
            &leaf_vk,
            during()
        ),
        "root pathLenConstraint=0 with an intermediate CA below it must be refused"
    );
}

#[test]
fn p384_ca_signing_es256_leaf_verifies_and_forged_p384_fails() {
    let ca_key = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap();
    let ca_p = ca_params("P384 Root", 2025, 2030, BasicConstraints::Unconstrained);
    let ca_cert = ca_p.self_signed(&ca_key).unwrap();
    let ca_issuer = Issuer::new(ca_p, ca_key);

    let (leaf_pair, leaf_vk) = make_key(&PKCS_ECDSA_P256_SHA256, "ES256");
    let leaf_cert = leaf_params("Leaf", 2026, 2027)
        .signed_by(&leaf_pair, &ca_issuer)
        .unwrap();
    assert!(
        admits(
            &[
                STANDARD.encode(leaf_cert.der()),
                STANDARD.encode(ca_cert.der()),
            ],
            &leaf_vk,
            during()
        ),
        "valid P-384 CA -> P-256 leaf chain must be admitted"
    );

    let wrong_p384_key = KeyPair::generate_for(&PKCS_ECDSA_P384_SHA384).unwrap();
    let wrong_p384_cert = ca_params("P384 Root", 2025, 2030, BasicConstraints::Unconstrained)
        .self_signed(&wrong_p384_key)
        .unwrap();
    assert!(
        !admits(
            &[
                STANDARD.encode(leaf_cert.der()),
                STANDARD.encode(wrong_p384_cert.der()),
            ],
            &leaf_vk,
            during()
        ),
        "forged P-384 issuer with matching DN must be refused"
    );
}

#[test]
fn overlong_chain_is_refused() {
    let (leaf_pair, leaf_vk) = make_key(&PKCS_ECDSA_P256_SHA256, "ES256");
    let cert = STANDARD.encode(
        leaf_params("Leaf", 2026, 2027)
            .self_signed(&leaf_pair)
            .unwrap()
            .der(),
    );
    let overlong = vec![cert; super::MAX_CHAIN_LEN + 1];
    assert!(!admits(&overlong, &leaf_vk, during()));
}

#[test]
fn unrecognized_critical_extension_is_refused_on_leaf_and_ca() {
    let ca_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
    let ca_p = ca_params("Root CA", 2025, 2030, BasicConstraints::Unconstrained);
    let ca_cert = ca_p.self_signed(&ca_key).unwrap();
    let ca_issuer = Issuer::new(ca_p, ca_key);

    let (leaf_pair, leaf_vk) = make_key(&PKCS_ECDSA_P256_SHA256, "ES256");

    // 1. Leaf carrying an unrecognized critical extension MUST be refused.
    let mut crit_leaf_p = leaf_params("Crit Leaf", 2026, 2027);
    let mut crit_ext =
        rcgen::CustomExtension::from_oid_content(&[1, 3, 6, 1, 4, 1, 99999, 1], vec![0x05, 0x00]);
    crit_ext.set_criticality(true);
    crit_leaf_p.custom_extensions.push(crit_ext);
    let crit_leaf = crit_leaf_p.signed_by(&leaf_pair, &ca_issuer).unwrap();
    assert!(
        !admits(
            &[
                STANDARD.encode(crit_leaf.der()),
                STANDARD.encode(ca_cert.der()),
            ],
            &leaf_vk,
            during()
        ),
        "leaf with unrecognized critical extension must be refused"
    );
    assert!(
        !admits(&[STANDARD.encode(crit_leaf.der())], &leaf_vk, during()),
        "single-cert leaf with unrecognized critical extension must be refused"
    );

    // 2. CA carrying an unrecognized critical extension MUST be refused.
    let crit_ca_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
    let mut crit_ca_p = ca_params("Crit CA", 2025, 2030, BasicConstraints::Unconstrained);
    let mut crit_ca_ext =
        rcgen::CustomExtension::from_oid_content(&[1, 3, 6, 1, 4, 1, 99999, 2], vec![0x05, 0x00]);
    crit_ca_ext.set_criticality(true);
    crit_ca_p.custom_extensions.push(crit_ca_ext);
    let crit_ca = crit_ca_p.self_signed(&crit_ca_key).unwrap();
    let crit_ca_issuer = Issuer::new(crit_ca_p, crit_ca_key);
    let good_leaf = leaf_params("Good Leaf", 2026, 2027)
        .signed_by(&leaf_pair, &crit_ca_issuer)
        .unwrap();
    assert!(
        !admits(
            &[
                STANDARD.encode(good_leaf.der()),
                STANDARD.encode(crit_ca.der()),
            ],
            &leaf_vk,
            during()
        ),
        "CA with unrecognized critical extension must be refused"
    );

    // 3. Control: non-critical unknown extension on leaf and CA is allowed (RFC 5280 §4.2).
    let noncrit_ca_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
    let mut noncrit_ca_p = ca_params("NonCrit CA", 2025, 2030, BasicConstraints::Unconstrained);
    let mut noncrit_ext =
        rcgen::CustomExtension::from_oid_content(&[1, 3, 6, 1, 4, 1, 99999, 3], vec![0x05, 0x00]);
    noncrit_ext.set_criticality(false);
    noncrit_ca_p.custom_extensions.push(noncrit_ext);
    let noncrit_ca = noncrit_ca_p.self_signed(&noncrit_ca_key).unwrap();
    let noncrit_ca_issuer = Issuer::new(noncrit_ca_p, noncrit_ca_key);
    let mut noncrit_leaf_p = leaf_params("NonCrit Leaf", 2026, 2027);
    let mut noncrit_leaf_ext =
        rcgen::CustomExtension::from_oid_content(&[1, 3, 6, 1, 4, 1, 99999, 4], vec![0x05, 0x00]);
    noncrit_leaf_ext.set_criticality(false);
    noncrit_leaf_p.custom_extensions.push(noncrit_leaf_ext);
    let noncrit_leaf = noncrit_leaf_p
        .signed_by(&leaf_pair, &noncrit_ca_issuer)
        .unwrap();
    assert!(
        admits(
            &[
                STANDARD.encode(noncrit_leaf.der()),
                STANDARD.encode(noncrit_ca.der()),
            ],
            &leaf_vk,
            during()
        ),
        "non-critical unknown extension must be ignored per RFC 5280 §4.2"
    );
}

#[test]
fn ca_cert_masquerading_as_leaf_is_refused() {
    let root_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
    let root_p = ca_params("Root CA", 2025, 2030, BasicConstraints::Unconstrained);
    let root_cert = root_p.self_signed(&root_key).unwrap();
    let root_issuer = Issuer::new(root_p, root_key);

    let (ca_leaf_pair, ca_leaf_vk) = make_key(&PKCS_ECDSA_P256_SHA256, "ES256");
    let mut ca_leaf_p = ca_params("Fake Leaf CA", 2026, 2027, BasicConstraints::Constrained(0));
    ca_leaf_p.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    let ca_leaf_cert = ca_leaf_p.signed_by(&ca_leaf_pair, &root_issuer).unwrap();

    assert!(
        !admits(
            &[STANDARD.encode(ca_leaf_cert.der())],
            &ca_leaf_vk,
            during()
        ),
        "single-cert CA masquerading as leaf must be refused"
    );
    assert!(
        !admits(
            &[
                STANDARD.encode(ca_leaf_cert.der()),
                STANDARD.encode(root_cert.der()),
            ],
            &ca_leaf_vk,
            during()
        ),
        "chained CA masquerading as leaf must be refused"
    );
}

#[test]
fn leaf_key_usage_without_digital_signature_is_refused() {
    let (leaf_pair, leaf_vk) = make_key(&PKCS_ECDSA_P256_SHA256, "ES256");

    for disallowed in [
        vec![KeyUsagePurpose::KeyEncipherment],
        vec![KeyUsagePurpose::KeyCertSign],
        vec![KeyUsagePurpose::CrlSign],
    ] {
        let mut p = leaf_params("Bad KU Leaf", 2026, 2027);
        p.key_usages = disallowed.clone();
        let cert = p.self_signed(&leaf_pair).unwrap();
        assert!(
            !admits(&[STANDARD.encode(cert.der())], &leaf_vk, during()),
            "leaf with KeyUsage {disallowed:?} lacking digitalSignature must be refused"
        );
    }

    // Control: leaf with KeyUsage containing digitalSignature is admitted.
    let mut ok_p = leaf_params("Good KU Leaf", 2026, 2027);
    ok_p.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    let ok_cert = ok_p.self_signed(&leaf_pair).unwrap();
    assert!(
        admits(&[STANDARD.encode(ok_cert.der())], &leaf_vk, during()),
        "leaf with KeyUsage::digitalSignature must be admitted"
    );
}

#[test]
fn single_cert_chain_with_mismatched_signature_algorithm_is_refused() {
    let (leaf_pair, leaf_vk) = make_key(&PKCS_ECDSA_P256_SHA256, "ES256");
    let cert = leaf_params("Leaf", 2026, 2027)
        .self_signed(&leaf_pair)
        .unwrap();
    let mut der = cert.der().as_ref().to_vec();
    // ECDSA-with-SHA256 OID DER bytes: 06 08 2A 86 48 CE 3D 04 03 02.
    // It appears twice: first in tbsCertificate.signature, second in outer signatureAlgorithm.
    let ecdsa_sha256_oid = [0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x02];
    let positions: Vec<usize> = der
        .windows(ecdsa_sha256_oid.len())
        .enumerate()
        .filter_map(|(i, w)| (w == ecdsa_sha256_oid).then_some(i))
        .collect();
    assert_eq!(
        positions.len(),
        2,
        "expected tbsCertificate.signature and outer signatureAlgorithm OIDs"
    );
    // Flip the outer signatureAlgorithm OID from ecdsa-with-SHA256 (.2) to ecdsa-with-SHA384 (.3).
    der[positions[1] + ecdsa_sha256_oid.len() - 1] = 0x03;

    assert!(
        !admits(&[STANDARD.encode(&der)], &leaf_vk, during()),
        "single-cert x5c with mismatched outer signatureAlgorithm != tbsCertificate.signature must be refused"
    );
}

#[test]
fn ca_with_non_critical_basic_constraints_is_refused() {
    let ca_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
    // Use IsCa::NoCa so rcgen does not emit a critical BasicConstraints, then
    // attach BasicConstraints { cA: TRUE } explicitly marked non-critical.
    let mut ca_p = CertificateParams::new(vec![]).unwrap();
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, "NonCrit BC CA");
    ca_p.distinguished_name = dn;
    ca_p.is_ca = IsCa::NoCa;
    ca_p.key_usages = vec![KeyUsagePurpose::KeyCertSign];
    ca_p.not_before = date_time_ymd(2025, 1, 1);
    ca_p.not_after = date_time_ymd(2030, 1, 1);
    // DER encoding of BasicConstraints ::= SEQUENCE { cA BOOLEAN DEFAULT FALSE } with cA = TRUE:
    // 30 03 01 01 FF
    let mut non_crit_bc = rcgen::CustomExtension::from_oid_content(
        &[2, 5, 29, 19],
        vec![0x30, 0x03, 0x01, 0x01, 0xff],
    );
    non_crit_bc.set_criticality(false);
    ca_p.custom_extensions.push(non_crit_bc);
    let ca_cert = ca_p.self_signed(&ca_key).unwrap();
    let ca_issuer = Issuer::new(ca_p, ca_key);

    let (leaf_pair, leaf_vk) = make_key(&PKCS_ECDSA_P256_SHA256, "ES256");
    let leaf_cert = leaf_params("Leaf", 2026, 2027)
        .signed_by(&leaf_pair, &ca_issuer)
        .unwrap();

    assert!(
        !admits(
            &[
                STANDARD.encode(leaf_cert.der()),
                STANDARD.encode(ca_cert.der()),
            ],
            &leaf_vk,
            during()
        ),
        "CA certificate with non-critical BasicConstraints must be refused per RFC 5280 §4.2.1.9"
    );
}

#[test]
fn leaf_with_malformed_non_critical_basic_constraints_is_refused() {
    let (leaf_pair, leaf_vk) = make_key(&PKCS_ECDSA_P256_SHA256, "ES256");
    let mut p = leaf_params("Malformed BC Leaf", 2026, 2027);
    // Attach BasicConstraints (OID 2.5.29.19) marked non-critical with invalid DER bytes.
    let mut bad_bc = rcgen::CustomExtension::from_oid_content(&[2, 5, 29, 19], vec![0xff, 0xff]);
    bad_bc.set_criticality(false);
    p.custom_extensions.push(bad_bc);
    let cert = p.self_signed(&leaf_pair).unwrap();
    assert!(
        !admits(&[STANDARD.encode(cert.der())], &leaf_vk, during()),
        "leaf with malformed non-critical BasicConstraints extension must fail closed"
    );

    // Same for a malformed non-critical KeyUsage extension (OID 2.5.29.15).
    let mut p_ku = leaf_params("Malformed KU Leaf", 2026, 2027);
    let mut bad_ku = rcgen::CustomExtension::from_oid_content(&[2, 5, 29, 15], vec![0xff, 0xff]);
    bad_ku.set_criticality(false);
    p_ku.custom_extensions.push(bad_ku);
    let cert_ku = p_ku.self_signed(&leaf_pair).unwrap();
    assert!(
        !admits(&[STANDARD.encode(cert_ku.der())], &leaf_vk, during()),
        "leaf with malformed non-critical KeyUsage extension must fail closed"
    );
}
