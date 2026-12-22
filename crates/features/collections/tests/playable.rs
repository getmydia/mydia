//! Play All (`Collections.get_playable_items/3`) on the collections
//! service, on every backend.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use mydia_db::harness::backends;
use mydia_library::FileRef;
use uuid::Uuid;

use crate::common::{self, movie};

#[tokio::test]
async fn playable_items_pick_movie_versions_by_resolution_priority() {
    for backend in backends() {
        let env = common::Env::new(backend).await;
        let me = env.user().await;
        let svc = env.service();
        let collection = svc.create(&me, common::manual("Shelf")).await.unwrap();
        let arrival = env.item(movie("Arrival")).await;
        let interlaced = Uuid::new_v4();
        let priority = Uuid::new_v4();
        env.sql(&[
            format!(
                "INSERT INTO media_files (id, media_item_id, relative_path, resolution, bitrate, \
                 inserted_at, updated_at) VALUES ('{interlaced}', '{arrival}', 'a-1080i.mkv', \
                 '1080i', 50000, '{}', '{}')",
                common::ADDED,
                common::ADDED
            ),
            format!(
                "INSERT INTO media_files (id, media_item_id, relative_path, resolution, bitrate, \
                 inserted_at, updated_at) VALUES ('{priority}', '{arrival}', 'a-720p.mkv', \
                 '720p', 1000, '{}', '{}')",
                common::ADDED,
                common::ADDED
            ),
        ])
        .await;
        assert_eq!(
            svc.add_items(&me, collection.id, &[arrival]).await.unwrap(),
            1
        );

        // `FileRanking.best/1` ranks `1080i` (1080 pixels) above `720p`,
        // while `resolution_priority` does not know `1080i` (0) and picks
        // `720p` (2), so the two rankings disagree.
        let best = env
            .library()
            .playable_file(&me, FileRef::Movie(arrival))
            .await
            .unwrap();
        assert_eq!(best.id, interlaced, "{backend:?}");

        let items = svc.playable_items(&me, collection.id, 100).await.unwrap();
        assert_eq!(items.len(), 1, "{backend:?}");
        assert_eq!(items[0].kind, "movie");
        assert_eq!(items[0].id, arrival);
        assert_eq!(items[0].file_id, priority, "{backend:?}");
        assert_eq!(items[0].title, "Arrival");
    }
}
