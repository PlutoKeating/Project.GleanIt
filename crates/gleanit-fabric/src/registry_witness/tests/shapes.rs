use super::refresh_append::Fixture;
use super::*;

fn positional(object: &Value, fields: &[&str]) -> Value {
    Value::Array(fields.iter().map(|field| object[*field].clone()).collect())
}

const ENTRY: &[&str] = &[
    "height",
    "parent",
    "signature",
    "change",
    "writer_device_id",
    "epoch_key_commitment",
    "writer_signature",
];
const CHANGE: &[&str] = &[
    "agent_id",
    "epoch",
    "op",
    "device_id",
    "ed25519_pubkey",
    "xwing_pubkey_blake3",
    "root_signature",
];

#[tokio::test]
async fn signed_positional_entry_is_rejected_with_zero_http() -> Result<()> {
    reject_signed_array(false).await
}

#[tokio::test]
async fn signed_positional_change_is_rejected_with_zero_http() -> Result<()> {
    reject_signed_array(true).await
}

async fn reject_signed_array(change_only: bool) -> Result<()> {
    let f = Fixture::new().await?;
    let entry = f.addition()?;
    let mut full = f.entries.clone();
    full.push(entry.clone());
    // These values have a valid complete v2 proof: only the JSON shape changes.
    let checkpoint = f.prefix(&full)?.checkpoint;
    let object = json!(entry);
    let mut nested = object.clone();
    nested["change"] = positional(&object["change"], CHANGE);
    let body = if change_only {
        nested
    } else {
        positional(&object, ENTRY)
    };
    f.refresh(&f.entries).await?;
    let bytes = serde_json::to_vec(&body).map_err(|_| unavailable())?;
    let server = async {
        match tokio::time::timeout(Duration::from_millis(100), receive(&f.net)).await {
            Ok(request) => {
                let (socket, _, received) = request?;
                assert_eq!(received, bytes);
                send(socket, json!({"height":checkpoint.height,"tip":checkpoint.tip,"freshness":"global_latest_unknown"})).await?;
                Ok::<_, GleanItError>(1)
            }
            Err(_) => Ok(0),
        }
    };
    let (requests, result) = tokio::join!(server, f.client.append_exact(&bytes));
    assert_eq!(requests?, 0, "array-shaped signed intent reached HTTP");
    assert!(result.is_err());
    assert!(f.client.verified_peers().current().is_none());
    Ok(())
}

#[tokio::test]
async fn positional_page_and_nested_roster_objects_are_rejected() -> Result<()> {
    let f = Fixture::new().await?;
    let page = f.page(&f.entries)?;
    let mut entry_array = page.clone();
    entry_array["entries"][0] = positional(&page["entries"][0], ENTRY);
    let mut change_array = page.clone();
    change_array["entries"][0]["change"] = positional(&page["entries"][0]["change"], CHANGE);
    for body in [
        positional(
            &page,
            &["height", "tip", "witness_epoch", "entries", "freshness"],
        ),
        entry_array,
        change_array,
    ] {
        f.refresh(&f.entries).await?;
        let server = async {
            let (socket, _, _) = receive(&f.net).await?;
            send(socket, body).await
        };
        let (sent, result) = tokio::join!(server, f.client.refresh_roster());
        sent?;
        assert!(result.is_err(), "array-shaped roster response was accepted");
        assert!(f.client.verified_peers().current().is_none());
    }
    Ok(())
}

#[tokio::test]
async fn positional_append_receipt_is_rejected() -> Result<()> {
    let f = Fixture::new().await?;
    f.refresh(&f.entries).await?;
    let entry = f.addition()?;
    let bytes = serde_json::to_vec(&entry).map_err(|_| unavailable())?;
    let mut full = f.entries.clone();
    full.push(entry);
    let cp = f.prefix(&full)?.checkpoint;
    let server = async {
        let (socket, _, _) = receive(&f.net).await?;
        send(socket, json!([cp.height, cp.tip, "global_latest_unknown"])).await
    };
    let (sent, result) = tokio::join!(server, f.client.append_exact(&bytes));
    sent?;
    assert!(result.is_err(), "array-shaped append receipt was accepted");
    assert!(f.client.verified_peers().current().is_none());
    Ok(())
}
