//! 信封与认准库公钥的办法照 `spec/vectors/product_envelope_v1.json` 逐条核对，并且自己封的自己打得开。
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use gleanit_crypto::product_envelope::{
    EnvelopeError, FollowError, LibraryPin, NextLibrary, ReaderKey, link_commitment, link_note,
    open_envelope, product_key_id, product_public, product_public_text, seal_envelope,
    seal_next_library,
};
use serde_json::Value;

type Outcome = std::result::Result<(), Box<dyn std::error::Error>>;

fn text<'a>(case: &'a Value, field: &str) -> &'a str {
    case[field].as_str().unwrap_or_default()
}

fn key(case: &Value, field: &str) -> std::result::Result<ReaderKey, base64::DecodeError> {
    Ok(ReaderKey::derive(
        &URL_SAFE_NO_PAD.decode(text(case, field))?,
    ))
}

#[test]
fn vectors_open_and_reject_as_written() -> Outcome {
    let vectors: Value = serde_json::from_str(include_str!(
        "../../../spec/vectors/product_envelope_v1.json"
    ))?;
    let list = |name: &str| vectors[name].as_array().cloned().unwrap_or_default();
    assert!(!list("open").is_empty() && !list("reject").is_empty());
    for case in list("open") {
        let id = text(&case, "id");
        let key = key(&case, "seed")?;
        assert_eq!(
            product_public_text(key.public()),
            text(&case, "public"),
            "{id}"
        );
        assert_eq!(product_key_id(key.public()), text(&case, "kid"), "{id}");
        let opened = open_envelope(
            &key,
            text(&case, "place"),
            case["envelope"].to_string().as_bytes(),
        )?;
        assert_eq!(&opened[..], text(&case, "plaintext").as_bytes(), "{id}");
    }
    for case in list("reject") {
        let refused = open_envelope(
            &key(&case, "seed")?,
            text(&case, "place"),
            case["envelope"].to_string().as_bytes(),
        );
        assert_eq!(
            refused.err().map(EnvelopeError::name),
            case["error"].as_str(),
            "{}",
            text(&case, "id")
        );
    }
    Ok(())
}

#[test]
fn what_is_sealed_opens_only_for_its_readers_and_only_in_place() -> Outcome {
    let (mine, theirs, stranger) = (
        ReaderKey::generate(),
        ReaderKey::generate(),
        ReaderKey::generate(),
    );
    let sealed = seal_envelope(
        "sayit/card/a/context",
        "只给两位".as_bytes(),
        &[*mine.public(), *theirs.public()],
    )?;
    assert!(!sealed.contains("只给"));
    let kept = ReaderKey::from_secret(&mine.secret()).ok_or("secret round trip")?;
    for reader in [&kept, &theirs] {
        assert_eq!(
            &open_envelope(reader, "sayit/card/a/context", sealed.as_bytes())?[..],
            "只给两位".as_bytes()
        );
    }
    assert_eq!(
        open_envelope(&stranger, "sayit/card/a/context", sealed.as_bytes()).err(),
        Some(EnvelopeError::WrongKey)
    );
    assert_eq!(
        open_envelope(&mine, "sayit/card/b/context", sealed.as_bytes()).err(),
        Some(EnvelopeError::Misplaced)
    );
    assert_eq!(
        seal_envelope("a|b", b"x", &[*mine.public()]).err(),
        Some(EnvelopeError::BadRequest)
    );
    Ok(())
}

fn bytes<const N: usize>(case: &Value, field: &str) -> std::result::Result<[u8; N], String> {
    URL_SAFE_NO_PAD
        .decode(text(case, field))
        .map_err(|e| e.to_string())?
        .try_into()
        .map_err(|_| format!("{field} 长度不对"))
}

fn pin_of(case: &Value) -> std::result::Result<LibraryPin, Box<dyn std::error::Error>> {
    Ok(LibraryPin {
        sub: text(case, "sub").into(),
        product: text(case, "product").into(),
        generation: case["gen"].as_u64().ok_or("gen")?,
        library: product_public(text(case, "L")).ok_or("L")?,
    })
}

#[test]
fn a_reader_trusts_a_library_only_by_the_code_the_scan_or_the_previous_generation() -> Outcome {
    let vectors: Value = serde_json::from_str(include_str!(
        "../../../spec/vectors/product_envelope_v1.json"
    ))?;
    let link = &vectors["link"];
    let list = |name: &str| link[name].as_array().cloned().unwrap_or_default();
    assert!(!list("codes").is_empty() && !list("scans").is_empty() && !list("follow").is_empty());
    let reader = key(&link["reader"], "ikm")?;
    assert_eq!(
        product_public_text(reader.public()),
        text(&link["reader"], "pub")
    );
    for case in list("codes") {
        let pin = pin_of(&case)?;
        let public = product_public(text(&case, "pk")).ok_or("pk")?;
        let (a, b) = (bytes(&case, "a")?, bytes(&case, "b")?);
        assert_eq!(link_commitment(&public, &a), text(&case, "commit"));
        assert_eq!(
            pin.short_code(&public, &a, &b).as_deref(),
            case["code"].as_str()
        );
    }
    for case in list("scans") {
        let pin = pin_of(&case)?;
        let public = product_public(text(&case, "pk")).ok_or("pk")?;
        let q = bytes(&case, "q")?;
        assert_eq!(link_note(&public, &q), text(&case, "message"));
        let tag = text(&case, "tag");
        assert_eq!(pin.scan_tag(&q, &public).as_deref(), Some(tag));
        assert!(pin.scan_tag_ok(&q, &public, tag));
        // 换掉库公钥、读者、代数、用户或产品，标记都对不上。
        let other = *ReaderKey::generate().public();
        assert!(!pin.scan_tag_ok(&q, &other, tag));
        for wrong in [
            LibraryPin {
                library: other,
                ..pin.clone()
            },
            LibraryPin {
                generation: pin.generation + 1,
                ..pin.clone()
            },
            LibraryPin {
                sub: "someone-else".into(),
                ..pin.clone()
            },
            LibraryPin {
                product: "jellit".into(),
                ..pin.clone()
            },
        ] {
            assert!(!wrong.scan_tag_ok(&q, &public, tag));
        }
    }
    for case in list("follow") {
        let pin: LibraryPin = serde_json::from_value(case["pin"].clone())?;
        let answer = &case["answer"];
        let next: Vec<NextLibrary> = serde_json::from_value(answer["next"].clone())?;
        let followed = pin.follow(
            &reader,
            text(answer, "product"),
            answer["gen"].as_u64().ok_or("gen")?,
            text(answer, "pub"),
            &next,
        );
        let name = text(&case, "name");
        match followed {
            Ok(pin) => assert_eq!(serde_json::to_value(pin)?, case["expect"], "{name}"),
            Err(error) => assert_eq!(Some(error.name()), case["error"].as_str(), "{name}"),
        }
    }
    Ok(())
}

#[test]
fn the_next_library_is_vouched_for_by_the_old_one() -> Outcome {
    let (reader, old, new, cloud) = (
        ReaderKey::generate(),
        ReaderKey::generate(),
        ReaderKey::generate(),
        ReaderKey::generate(),
    );
    let pin = LibraryPin {
        sub: "u".into(),
        product: "sayit".into(),
        generation: 1,
        library: *old.public(),
    };
    let follow = |by: &ReaderKey, to: &ReaderKey| {
        let next = seal_next_library(&pin, by, reader.public(), to.public());
        pin.follow(
            &reader,
            "sayit",
            2,
            &product_public_text(to.public()),
            &next.into_iter().collect::<Vec<_>>(),
        )
    };
    assert_eq!(follow(&old, &new)?.library, *new.public());
    assert_eq!(follow(&cloud, &cloud), Err(FollowError::Tampered));
    Ok(())
}
