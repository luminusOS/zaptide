use std::{hint::black_box, rc::Rc};

use criterion::{BatchSize, BenchmarkId, Criterion, criterion_group, criterion_main};
use zaptide::{
    benchmark::{ACTIVE_MESSAGE_LIMIT, Chat, trim_message_window},
    native_chat_list::ChatListProjection,
};

fn chats(count: usize) -> Vec<Rc<Chat>> {
    (0..count)
        .map(|i| Rc::new(Chat::new(format!("fixture-{i}"), format!("Contact {i:05}"))))
        .collect()
}

fn projections(c: &mut Criterion) {
    let mut group = c.benchmark_group("chat_list");
    for count in [1_000, 10_000] {
        let fixture = chats(count);
        group.bench_with_input(
            BenchmarkId::new("replace_snapshot", count),
            &fixture,
            |b, chats| {
                b.iter_batched(
                    || chats.clone(),
                    |snapshot| {
                        let mut projection = ChatListProjection::default();
                        projection.replace_shared_snapshot(snapshot);
                        black_box(projection)
                    },
                    BatchSize::SmallInput,
                )
            },
        );
        let mut projection = ChatListProjection::default();
        projection.replace_shared_snapshot(fixture);
        let last_id = format!("fixture-{}", count - 1);
        assert!(projection.select(&last_id));
        group.bench_with_input(
            BenchmarkId::new("select_last_id", count),
            &last_id,
            |b, id| b.iter(|| black_box(projection.select(black_box(id.as_str())))),
        );
        for query in ["Contact", "Contact 00042", "not found"] {
            projection.set_query(query);
            let expected = match query {
                "Contact" => count,
                "Contact 00042" => 1,
                _ => 0,
            };
            assert_eq!(projection.visible().count(), expected);
            group.bench_with_input(
                BenchmarkId::new(format!("search_{query}"), count),
                &projection,
                |b, projection| b.iter(|| black_box(projection.visible().count())),
            );
        }
    }
    group.finish();
}

fn history_window(c: &mut Criterion) {
    let ids: Vec<_> = (0..ACTIVE_MESSAGE_LIMIT + 100)
        .map(|i| format!("synthetic-{i}"))
        .collect();
    for (name, older) in [("older_page", true), ("newer_page", false)] {
        let mut retained = ids.clone();
        let removed = trim_message_window(&mut retained, older, ACTIVE_MESSAGE_LIMIT);
        if older {
            assert_eq!(retained, ids[..ACTIVE_MESSAGE_LIMIT]);
            assert!(removed.iter().eq(ids[ACTIVE_MESSAGE_LIMIT..].iter().rev()));
        } else {
            assert_eq!(retained, ids[100..]);
            assert_eq!(removed, ids[..100]);
        }
        c.bench_function(&format!("history/trim_window_ids_{name}_100"), |b| {
            b.iter_batched(
                || ids.clone(),
                |mut ids| {
                    let removed = trim_message_window(&mut ids, older, ACTIVE_MESSAGE_LIMIT);
                    black_box((ids, removed))
                },
                BatchSize::SmallInput,
            )
        });
    }
}

criterion_group!(benches, projections, history_window);
criterion_main!(benches);
