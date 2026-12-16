use criterion::{Criterion, criterion_group, criterion_main};
use std::hint::black_box;
use sup_core::{demo, search_key};

fn inbox(c: &mut Criterion) {
    let keys: Vec<_> = (0..100_000)
        .map(|i| search_key(&demo::history_row(sup_core::MessageId(i as u32), i).text))
        .collect();
    c.bench_function("scan_100k_normalized_messages", |b| {
        b.iter(|| {
            let query = search_key(black_box("في"));
            keys.iter().filter(|t| t.contains(&query)).count()
        })
    });
    c.bench_function("generate_30_visible_messages", |b| {
        b.iter(|| {
            (0..30)
                .map(|i| demo::history_row(sup_core::MessageId(i as u32), i))
                .collect::<Vec<_>>()
        })
    });
}
criterion_group!(benches, inbox);
criterion_main!(benches);
