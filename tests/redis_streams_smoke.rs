//! Smoke test for the Redis Streams transport. Skips when REDIS_URL is unset.
//! Run with: cargo test -p simplixin --test redis_streams_smoke -- --nocapture
use simplixin_queue::Queue;
use uuid::Uuid;

#[tokio::test]
async fn streams_publish_claim_ack_and_reclaim() {
    simplixin::init_crypto_provider();
    dotenvy::dotenv().ok();
    let Ok(url) = std::env::var("REDIS_URL") else {
        eprintln!("REDIS_URL not set; skipping Redis smoke test");
        return;
    };
    if url.is_empty() {
        eprintln!("REDIS_URL empty; skipping Redis smoke test");
        return;
    }

    let queue = match Queue::connect(&url).await {
        Ok(queue) => queue,
        Err(err) => {
            eprintln!("Redis unreachable ({err}); skipping Redis smoke test");
            return;
        }
    };
    let stream = format!("simplixin:test:{}", Uuid::new_v4());
    let group = "test-consumer-group";

    queue
        .ensure_group(&stream, group)
        .await
        .expect("create consumer group");
    // Calling twice must be harmless (BUSYGROUP).
    queue
        .ensure_group(&stream, group)
        .await
        .expect("re-create consumer group");

    let first_id = Uuid::new_v4();
    let stream_id = queue
        .publish(&stream, first_id, "publish_social_post")
        .await
        .expect("publish first job");

    let claimed = queue
        .claim(&stream, group, "consumer-a", 10, 500)
        .await
        .expect("claim first job");
    assert!(
        claimed
            .iter()
            .any(|m| m.job_id == first_id && m.stream_id == stream_id),
        "published job was not claimed: {claimed:?}"
    );
    queue
        .ack(&stream, group, &stream_id)
        .await
        .expect("ack first job");

    // A claimed-but-unacked entry must be recoverable by another consumer.
    let second_id = Uuid::new_v4();
    queue
        .publish(&stream, second_id, "process_automation_event")
        .await
        .expect("publish second job");
    let pending = queue
        .claim(&stream, group, "consumer-a", 10, 500)
        .await
        .expect("claim second job");
    assert!(pending.iter().any(|m| m.job_id == second_id));

    let reclaimed = queue
        .reclaim_stale(&stream, group, "consumer-b", 0, 10)
        .await
        .expect("reclaim stale entries");
    let recovered = reclaimed
        .iter()
        .find(|m| m.job_id == second_id)
        .expect("stale job was not reclaimed");
    queue
        .ack(&stream, group, &recovered.stream_id)
        .await
        .expect("ack reclaimed job");
}
