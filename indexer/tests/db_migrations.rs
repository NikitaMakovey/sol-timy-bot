//! Forward migrations over pre-existing data.
//! Requires `TEST_DATABASE_URL`; `#[ignore]`d by default (`cargo test -- --include-ignored`).

mod common;

use timy_indexer::store::MIGRATOR;

/// 0003 drops legacy memo `payment` history: undelivered `payment` webhooks and
/// `reverted` notices for them must never reach the server, escrow rows stay
/// untouched, and `payment` can no longer be inserted.
#[tokio::test]
#[ignore = "needs TEST_DATABASE_URL; run with --include-ignored"]
async fn migration_0003_removes_memo_payments_and_keeps_escrow_events() {
    let db = common::TestDb::create_unmigrated()
        .await
        .expect("TEST_DATABASE_URL is not set: DB tests must not pass without a database");
    let pool = db.store.pool();

    // Apply 0001 + 0002 only (the schema a deployed indexer had before 0003).
    let old = std::env::temp_dir().join(format!("timy_migrations_{}", hex::encode(rand::random::<[u8; 6]>())));
    std::fs::create_dir_all(&old).unwrap();
    for f in ["0001_init.sql", "0002_review_finality_status.sql"] {
        std::fs::copy(format!("{}/migrations/{f}", env!("CARGO_MANIFEST_DIR")), old.join(f)).unwrap();
    }
    sqlx::migrate::Migrator::new(old.as_path()).await.unwrap().run(pool).await.unwrap();
    std::fs::remove_dir_all(&old).ok();

    for (sig, ix, kind, order) in
        [("pay", 0, "payment", Some("o1")), ("buy", 0, "escrow_purchase", Some("o2")), ("dep", 0, "deposit", None)]
    {
        sqlx::query("INSERT INTO tx_seen (signature, slot, failed, commitment) VALUES ($1, 1, false, 'confirmed')")
            .bind(sig)
            .execute(pool)
            .await
            .unwrap();
        let id = format!("{sig}:{ix}");
        sqlx::query(
            "INSERT INTO chain_events (id, signature, ix_index, kind, slot, order_id, data, commitment)
             VALUES ($1, $2, $3, $4, 1, $5, '{}', 'confirmed')",
        )
        .bind(&id)
        .bind(sig)
        .bind(ix)
        .bind(kind)
        .bind(order)
        .execute(pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO outbox (id, event_id, kind, body) VALUES ($1, $1, $2, '{}')")
            .bind(&id)
            .bind(kind)
            .execute(pool)
            .await
            .unwrap();
    }
    sqlx::query("INSERT INTO outbox (id, event_id, kind, body) VALUES ('pay:0:reverted', 'pay:0', 'reverted', '{}')")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO outbox (id, event_id, kind, body) VALUES ('buy:0:reverted', 'buy:0', 'reverted', '{}')")
        .execute(pool)
        .await
        .unwrap();

    MIGRATOR.run(pool).await.expect("0003 applies on top of 0001/0002");

    let kinds: Vec<String> =
        sqlx::query_scalar("SELECT kind FROM chain_events ORDER BY id").fetch_all(pool).await.unwrap();
    assert_eq!(kinds, vec!["escrow_purchase", "deposit"]);
    let outbox: Vec<String> = sqlx::query_scalar("SELECT id FROM outbox ORDER BY id").fetch_all(pool).await.unwrap();
    assert_eq!(outbox, vec!["buy:0", "buy:0:reverted", "dep:0"]);
    assert_eq!(db.count("SELECT count(*) FROM tx_seen").await, 3, "processed-signature markers are kept");

    let err = sqlx::query(
        "INSERT INTO chain_events (id, signature, ix_index, kind, slot, data, commitment)
         VALUES ('pay:1', 'pay', 1, 'payment', 1, '{}', 'confirmed')",
    )
    .execute(pool)
    .await
    .unwrap_err();
    assert!(err.to_string().contains("chain_events_kind_check"), "{err}");
    db.cleanup().await;
}
