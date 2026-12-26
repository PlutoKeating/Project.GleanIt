//! 信封与配对照 `spec/vectors/product_envelope_v1.json` 逐条核对，并且自己封的自己打得开。
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use gleanit_crypto::product_envelope::{
    EnvelopeError, ReaderKey, open_envelope, pairing_note, pairing_tag, pairing_tag_ok,
    product_key_id, product_public, product_public_text, seal_envelope,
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
fn vectors_open_reject_and_pair_as_written() -> Outcome {
    let vectors: Value = serde_json::from_str(include_str!(
        "../../../spec/vectors/product_envelope_v1.json"
    ))?;
    let list = |name: &str| vectors[name].as_array().cloned().unwrap_or_default();
    assert!(!list("open").is_empty() && !list("reject").is_empty() && !list("pairing").is_empty());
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
    for case in list("pairing") {
        let reader = key(&case, "reader_seed")?;
        let library = product_public(text(&case, "library_public")).ok_or("library key")?;
        let secret: [u8; 16] = URL_SAFE_NO_PAD
            .decode(text(&case, "secret"))?
            .try_into()
            .map_err(|_| "secret length")?;
        let product = text(&case, "product");
        assert_eq!(pairing_note(reader.public(), &secret), text(&case, "note"));
        let tag = pairing_tag(product, &secret, reader.public(), &library);
        assert_eq!(tag, text(&case, "tag"));
        assert!(pairing_tag_ok(
            product,
            &secret,
            reader.public(),
            &library,
            &tag
        ));
        // 云端换掉库公钥、换掉读者、挪给另一款产品，标记都对不上。
        let other = ReaderKey::generate();
        assert!(!pairing_tag_ok(
            product,
            &secret,
            reader.public(),
            other.public(),
            &tag
        ));
        assert!(!pairing_tag_ok(
            product,
            &secret,
            other.public(),
            &library,
            &tag
        ));
        assert!(!pairing_tag_ok(
            "jellit",
            &secret,
            reader.public(),
            &library,
            &tag
        ));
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
