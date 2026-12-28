use std::hint::black_box;
use std::io::Cursor;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
use zaptide::{
    native_media::{
        ThumbnailPlaceholder, ThumbnailResult, decode_inline_thumbnail, decode_thumbnail,
        inline_image_format, is_inline_thumbnail,
    },
    voice,
};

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

fn synthetic_oversized_png_header(width: u32, height: u32) -> Vec<u8> {
    let mut png = synthetic_image(16, 16, ImageFormat::Png);
    png[16..20].copy_from_slice(&width.to_be_bytes());
    png[20..24].copy_from_slice(&height.to_be_bytes());
    png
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

    let portrait_jpeg = synthetic_image(768, 1024, ImageFormat::Jpeg);
    let ThumbnailResult::Image(portrait) = decode_thumbnail(&portrait_jpeg) else {
        panic!("synthetic portrait JPEG must decode");
    };
    assert_eq!((portrait.width, portrait.height), (384, 512));
    c.bench_function("media/decode_resize_portrait_jpeg_768x1024", |b| {
        b.iter_batched(
            || (),
            |()| black_box(decode_thumbnail(black_box(&portrait_jpeg))),
            BatchSize::SmallInput,
        )
    });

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

    for (name, format) in [("jpeg", ImageFormat::Jpeg), ("webp", ImageFormat::WebP)] {
        let inline = synthetic_image(256, 256, format);
        let ThumbnailResult::Image(decoded) = decode_inline_thumbnail(&inline) else {
            panic!("synthetic inline {name} must decode");
        };
        assert_eq!((decoded.width, decoded.height), (256, 256));
        c.bench_function(&format!("media/decode_inline_{name}_256x256"), |b| {
            b.iter_batched(
                || (),
                |()| black_box(decode_inline_thumbnail(black_box(&inline))),
                BatchSize::SmallInput,
            )
        });
    }

    let oversized = synthetic_oversized_png_header(12_000, 12_000);
    assert!(matches!(
        decode_thumbnail(&oversized),
        ThumbnailResult::Placeholder(
            ThumbnailPlaceholder::TooLarge | ThumbnailPlaceholder::DecodeFailed
        )
    ));
    c.bench_function("media/reject_oversized_header_png", |b| {
        b.iter(|| black_box(decode_thumbnail(black_box(&oversized))))
    });

    let sniff_samples: Vec<&[u8]> = vec![
        b"\xff\xd8\xff\xe0synthetic-jpeg",
        b"\x89PNG\r\n\x1a\nsynthetic-png",
        b"RIFF\x24\x00\x00\x00WEBPVP8 ",
        b"GIF89a\x01\x00\x01\x00",
        b"%PDF-1.7\n",
        b"not-an-image",
    ];
    assert_eq!(
        sniff_samples
            .iter()
            .filter(|bytes| inline_image_format(bytes).is_some())
            .count(),
        3
    );
    c.bench_function("media/inline_format_sniff_batch", |b| {
        b.iter(|| {
            let mut valid = 0usize;
            for sample in black_box(&sniff_samples) {
                if inline_image_format(sample).is_some() && is_inline_thumbnail(sample) {
                    valid += 1;
                }
            }
            black_box(valid)
        })
    });
}

fn synthetic_tone(rate: u32, seconds: f32, amplitude: f32) -> Vec<f32> {
    (0..(rate as f32 * seconds) as usize)
        .map(|i| {
            let t = i as f32 / rate as f32;
            ((t * 440.0 * std::f32::consts::TAU).sin()
                + 0.35 * (t * 880.0 * std::f32::consts::TAU).sin())
                * amplitude
        })
        .collect()
}

fn voice_processing(c: &mut Criterion) {
    let stereo_44k1: Vec<f32> = synthetic_tone(44_100, 1.0, 0.4)
        .into_iter()
        .flat_map(|sample| [sample, sample * 0.8])
        .collect();
    let resampled = voice::mono_at_rate(&stereo_44k1, 2, 44_100);
    assert!((resampled.len() as i64 - i64::from(voice::RATE)).abs() <= 2);
    c.bench_function("voice/mono_at_rate_stereo_44k1_1s", |b| {
        b.iter(|| black_box(voice::mono_at_rate(black_box(&stereo_44k1), 2, 44_100)))
    });

    let quiet_2s = synthetic_tone(voice::RATE, 2.0, 0.15);
    let mut normalized = quiet_2s.clone();
    voice::normalize(&mut normalized);
    let peak = normalized.iter().fold(0.0f32, |a, s| a.max(s.abs()));
    assert!((peak - 0.89).abs() < 0.02);
    c.bench_function("voice/normalize_48k_2s", |b| {
        b.iter_batched(
            || quiet_2s.clone(),
            |mut samples| {
                voice::normalize(&mut samples);
                black_box(samples)
            },
            BatchSize::SmallInput,
        )
    });

    let clip_5s = synthetic_tone(voice::RATE, 5.0, 0.45);
    let bars = voice::waveform(&clip_5s);
    assert_eq!(bars.len(), voice::BARS);
    assert!(bars.contains(&100));
    c.bench_function("voice/waveform_48k_5s", |b| {
        b.iter(|| black_box(voice::waveform(black_box(&clip_5s))))
    });

    let clip_1s = synthetic_tone(voice::RATE, 1.0, 0.45);
    let encoded = voice::encode(&clip_1s).expect("synthetic clip encodes to opus/ogg");
    assert!(encoded.starts_with(b"OggS"));
    c.bench_function("voice/encode_opus_ogg_1s", |b| {
        b.iter(|| black_box(voice::encode(black_box(&clip_1s)).expect("encode")))
    });
}

criterion_group!(benches, thumbnail_decode, voice_processing);
criterion_main!(benches);
