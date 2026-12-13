use std::hint::black_box;
use std::io::Cursor;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
use zaptide::native_media::{ThumbnailResult, decode_inline_thumbnail, decode_thumbnail};

fn synthetic_image(width: u32, height: u32, format: ImageFormat) -> Vec<u8> {
    let image = RgbImage::from_fn(width, height, |x, y| {
        Rgb([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8])
    });
    let mut encoded = Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(image)
        .write_to(&mut encoded, format)
        .expect("encode synthetic thumbnail");
    encoded.into_inner()
}

fn thumbnail_decode(c: &mut Criterion) {
    for (name, format) in [
        ("png", ImageFormat::Png),
        ("jpeg", ImageFormat::Jpeg),
        ("webp", ImageFormat::WebP),
    ] {
        let input = synthetic_image(1024, 768, format);
        let ThumbnailResult::Image(decoded) = decode_thumbnail(&input) else {
            panic!("synthetic {name} must decode");
        };
        assert_eq!((decoded.width, decoded.height), (512, 384));
        c.bench_function(&format!("media/decode_resize_{name}_1024x768"), |b| {
            b.iter_batched(
                || (),
                |()| black_box(decode_thumbnail(black_box(&input))),
                BatchSize::SmallInput,
            )
        });
    }
    let input = synthetic_image(128, 96, ImageFormat::Png);
    let ThumbnailResult::Image(decoded) = decode_inline_thumbnail(&input) else {
        panic!("synthetic inline PNG must decode");
    };
    assert_eq!((decoded.width, decoded.height), (128, 96));
    c.bench_function("media/decode_inline_png_128x96", |b| {
        b.iter_batched(
            || (),
            |()| black_box(decode_inline_thumbnail(black_box(&input))),
            BatchSize::SmallInput,
        )
    });
}

criterion_group!(benches, thumbnail_decode);
criterion_main!(benches);
