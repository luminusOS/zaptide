use std::hint::black_box;
use std::io::Cursor;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use zaptide::{
    benchmark::{
        COUNTRIES, Color, LinkActivation, ListNameProblem, MAX_VCARD_CONTACTS, MentionLabel,
        block_ranges, clock, copy_stamp, country_from_locale, country_international,
        css_for_palette, display_mentions, formatting_spans, link_activation, link_preview_ranges,
        linkify_markup_with_mentions, list_name_problem, parse_link_preview, parse_palette,
        parse_vcards, phone, same_day, scrub_media_metadata,
    },
    voice,
};

fn mentions_fixture(count: usize) -> Vec<MentionLabel> {
    (0..count)
        .map(|i| MentionLabel {
            user: format!("5511999{:05}", i),
            label: if i % 4 == 0 {
                format!("José & Ana {i}")
            } else {
                format!("Member {i}")
            },
            phone: (i % 3 != 0).then(|| format!("5511999{:05}", i)),
            hint: (i % 3 == 0).then(|| format!("Group participant #{i}")),
        })
        .collect()
}

fn safety_and_formatting(c: &mut Criterion) {
    let mut group = c.benchmark_group("safety");

    let plain = "Hey, are we still meeting at 14:30 near the station? Bring the notes.";
    assert_eq!(linkify_markup_with_mentions(plain, &[]), plain);
    group.bench_function("linkify_plain_short", |b| {
        b.iter(|| black_box(linkify_markup_with_mentions(black_box(plain), &[])))
    });

    let rich = "\
> Quoted update from earlier: check <release & notes>
- Review *important _nested_ changes* and ~deprecated flags~
- Run `cargo test --locked` before tagging
```
fn example(a: i32, b: i32) -> i32 {
    a + b
}
```
Links: https://example.com/releases/v1.0_(final)?tab=notes&lang=en, www.gnome.org/apps., \
https://wa.me/5511987654321 and phone +55 11 98765-4321.";
    let rendered = linkify_markup_with_mentions(rich, &[]);
    assert!(rendered.contains("<b>important <i>nested</i> changes</b>"));
    assert!(rendered.contains("zaptide-chat:5511987654321"));
    assert!(rendered.contains("https://www.gnome.org/apps"));
    group.bench_function("linkify_rich_formatted_message", |b| {
        b.iter(|| black_box(linkify_markup_with_mentions(black_box(rich), &[])))
    });

    let mentions = mentions_fixture(64);
    let mention_text = "Ping @551199900000 @551199900012 and @551199900063 about *status* \
        with @551199900004 and unknown @nobody plus https://example.org/docs.";
    let rendered_mentions = linkify_markup_with_mentions(mention_text, &mentions);
    assert!(rendered_mentions.contains("@José &amp; Ana 0"));
    assert!(rendered_mentions.contains("@Member 63"));
    group.bench_function("linkify_with_mentions_64", |b| {
        b.iter(|| {
            black_box(linkify_markup_with_mentions(
                black_box(mention_text),
                black_box(&mentions),
            ))
        })
    });

    let displayed = display_mentions(mention_text, &mentions);
    assert!(displayed.contains("@José & Ana 0"));
    group.bench_function("display_mentions_64", |b| {
        b.iter(|| {
            black_box(display_mentions(
                black_box(mention_text),
                black_box(&mentions),
            ))
        })
    });

    let adversarial = format!(
        "{}{}{}",
        "*a _b ~c `d ".repeat(80),
        "(((www.invalid..host))) ".repeat(40),
        "https://example.com/a/b/../../../c ".repeat(20),
    );
    let adversarial_out = linkify_markup_with_mentions(&adversarial, &[]);
    assert!(!adversarial_out.is_empty());
    group.bench_function("linkify_adversarial_unclosed_markers", |b| {
        b.iter(|| black_box(linkify_markup_with_mentions(black_box(&adversarial), &[])))
    });

    let many_links: String = (0..50)
        .map(|i| match i % 5 {
            0 => format!("https://example.com/item/{i}?ref=chat&ok=1 "),
            1 => format!("www.example-{i}.org/path_(v2). "),
            2 => format!("https://wa.me/551190000{:04} ", i),
            3 => format!("http://sub.example.net/a/../b/{i}#sec "),
            _ => format!("www.bad\\host-{i}.invalid "),
        })
        .collect();
    let many_links_out = linkify_markup_with_mentions(&many_links, &[]);
    assert!(many_links_out.contains("zaptide-chat:5511900000002"));
    group.bench_function("linkify_many_links_50", |b| {
        b.iter(|| black_box(linkify_markup_with_mentions(black_box(&many_links), &[])))
    });

    let composer_draft = format!("{rich}\n1. First numbered item\n2. Second numbered item\n");
    let spans = formatting_spans(&composer_draft);
    assert!(spans.len() >= 8);
    group.bench_function("formatting_spans_rich_composer", |b| {
        b.iter(|| {
            let spans = formatting_spans(black_box(&composer_draft));
            let blocks = spans
                .iter()
                .filter_map(|span| block_ranges(&composer_draft, span))
                .count();
            black_box((spans, blocks))
        })
    });

    let uris = [
        "https://example.com/path?a=1",
        "zaptide-chat:5511987654321",
        "zaptide-mention:",
        "file:///etc/passwd",
        "javascript:alert(1)",
        "http://gnome.org/news",
        "smb://server/share",
        "https://example.org/foo\\bar",
    ];
    assert!(matches!(link_activation(uris[0]), LinkActivation::Web(_)));
    assert_eq!(
        link_activation(uris[1]),
        LinkActivation::Chat("5511987654321")
    );
    assert_eq!(link_activation(uris[3]), LinkActivation::Ignore);
    group.bench_function("link_activation_batch", |b| {
        b.iter(|| {
            let mut active = 0usize;
            for uri in black_box(&uris) {
                if !matches!(link_activation(uri), LinkActivation::Ignore) {
                    active += 1;
                }
            }
            black_box(active)
        })
    });

    let unicode_rich = "\
> مرحبا بالعالم *مهم جدا* و _تفاصيل_
- 日本語テスト ~古いテキスト~ と `コード` 🚀✨
- Café résumé naïve: https://example.com/café_(2026)?q=日本語&ok=1
- Deep link https://wa.me/5511999998888 and +81 3-1234-5678";
    let unicode_out = linkify_markup_with_mentions(unicode_rich, &[]);
    assert!(unicode_out.contains("<b>مهم جدا</b>"));
    assert!(unicode_out.contains("zaptide-chat:5511999998888"));
    group.bench_function("linkify_unicode_rtl_cjk_emoji", |b| {
        b.iter(|| black_box(linkify_markup_with_mentions(black_box(unicode_rich), &[])))
    });

    group.finish();
}

fn parsing_and_themes(c: &mut Criterion) {
    let mut group = c.benchmark_group("parsing");

    let single_vcard = "\
BEGIN:VCARD\r\n\
VERSION:3.0\r\n\
FN;CHARSET=UTF-8;ENCODING=QUOTED-PRINTABLE:Jo=C3=A3o da Silva =\r\n\
 Pereira\r\n\
N:Pereira;Jo\\,ao;;;\r\n\
TEL;TYPE=CELL;waid=5511987654321:+55 11 98765-4321\r\n\
TEL;TYPE=WORK:+1-555-010-2020\r\n\
ORG:Synthetic Org\r\n\
END:VCARD\r\n";
    let parsed_single = parse_vcards(single_vcard);
    assert_eq!(parsed_single.len(), 1);
    assert_eq!(parsed_single[0].phones.len(), 2);
    group.bench_function("vcard_single_quoted_printable", |b| {
        b.iter(|| black_box(parse_vcards(black_box(single_vcard))))
    });

    let vcard_bundle: String = (0..MAX_VCARD_CONTACTS)
        .map(|i| {
            format!(
                "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Synthetic Contact {i:02}\r\n\
                 TEL;TYPE=CELL;waid=551190000{:04}:+55 11 90000-{:04}\r\n\
                 END:VCARD\r\n",
                i, i
            )
        })
        .collect();
    assert_eq!(parse_vcards(&vcard_bundle).len(), MAX_VCARD_CONTACTS);
    group.bench_function("vcard_bundle_32_contacts", |b| {
        b.iter(|| black_box(parse_vcards(black_box(&vcard_bundle))))
    });

    let padding = "<div class=\"item\">Synthetic article paragraph content.</div>\n".repeat(160);
    let html = format!(
        "<!doctype html><html><head>\
         <meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width\">\
         <title>Fallback &amp; Title</title>\
         <meta property=\"og:site_name\" content=\"Example News\">\
         <meta property=\"og:title\" content=\"Release &amp; Benchmarks: &quot;Fast&quot; Path\">\
         <meta property=\"og:description\" content=\"Detailed summary with &#39;entities&#39; &lt;ok&gt;.\">\
         <meta property=\"og:image\" content=\"/images/card.jpg\">\
         </head><body>{padding}</body></html>"
    );
    let preview = parse_link_preview(&html).expect("valid OG html");
    assert_eq!(
        preview.title.as_deref(),
        Some("Release & Benchmarks: \"Fast\" Path")
    );
    group.bench_function("link_preview_html_og_tags", |b| {
        b.iter(|| black_box(parse_link_preview(black_box(&html))))
    });

    let link_text = "Check https://example.com/one, also http://example.org/two_(draft) and \
        https://gnome.org/three?a=1&b=2 with emoji 🚀 and accents café.";
    assert_eq!(link_preview_ranges(link_text).len(), 3);
    group.bench_function("link_preview_char_ranges", |b| {
        b.iter(|| black_box(link_preview_ranges(black_box(link_text))))
    });

    let palette_json = r##"{
        "base": "dark",
        "colors": {
            "window": "#101820",
            "panel": "#16202a",
            "surface": "#1e2c38",
            "surface_hover": "#263746",
            "outline": "#324656",
            "text": "#eaf1f8",
            "secondary": "#9fb1c1",
            "accent": "#25d366",
            "on_accent": "#08140d",
            "danger": "#e5534b"
        }
    }"##;
    let parsed_palette = parse_palette(palette_json).expect("valid custom palette");
    let css = css_for_palette(&parsed_palette);
    assert!(css.contains("--accent-bg-color: #25d366"));
    group.bench_function("theme_palette_json_and_css", |b| {
        b.iter(|| {
            let palette = parse_palette(black_box(palette_json)).expect("palette");
            black_box(css_for_palette(&palette))
        })
    });

    let locales = [
        "pt_BR.UTF-8",
        "en_US.UTF-8",
        "de_DE.UTF-8",
        "ja_JP.UTF-8",
        "fr_FR@euro",
        "C",
    ];
    assert_eq!(COUNTRIES[country_from_locale(locales[0])].iso, "BR");
    group.bench_function("country_locale_and_labels", |b| {
        b.iter(|| {
            let mut total = 0usize;
            for locale in black_box(&locales) {
                let country = &COUNTRIES[country_from_locale(locale)];
                total +=
                    country.label().len() + country_international(country, "11 98765-4321").len();
            }
            black_box(total)
        })
    });

    let existing_lists: Vec<String> = (0..32).map(|i| format!("Custom List {i:02}")).collect();
    let existing_refs: Vec<&str> = existing_lists.iter().map(String::as_str).collect();
    assert_eq!(
        list_name_problem("  custom list 15 ", existing_refs.iter().copied()),
        Some(ListNameProblem::Taken)
    );
    assert_eq!(
        list_name_problem("New Café List", existing_refs.iter().copied()),
        None
    );
    group.bench_function("list_name_validation_batch", |b| {
        b.iter(|| {
            let taken = list_name_problem(
                black_box("  custom list 15 "),
                black_box(&existing_refs).iter().copied(),
            );
            let fresh = list_name_problem(
                black_box("New Café List"),
                black_box(&existing_refs).iter().copied(),
            );
            let long = list_name_problem(
                black_box("This list name is far too long for limit"),
                black_box(&existing_refs).iter().copied(),
            );
            black_box((taken, fresh, long))
        })
    });

    group.finish();
}

fn formatting_helpers(c: &mut Criterion) {
    let mut group = c.benchmark_group("formatting");

    let numbers = [
        "5511987654321",
        "14155552671",
        "442079460958",
        "493012345678",
        "33142685300",
        "81312345678",
        "61293744000",
        "351912345678",
        "525512345678",
        "999000111222333",
    ];
    assert!(phone(numbers[0]).starts_with("+55"));
    group.bench_function("phone_international_batch_10", |b| {
        b.iter(|| {
            let mut total = 0usize;
            for digits in black_box(&numbers) {
                total += phone(digits).len();
            }
            black_box(total)
        })
    });

    let timestamps: Vec<i64> = (0..20).map(|i| 1_750_000_000 + i * 7_200).collect();
    assert!(!clock(timestamps[0]).is_empty());
    assert!(!copy_stamp(timestamps[0]).is_empty());
    group.bench_function("timestamps_batch_20", |b| {
        b.iter(|| {
            let mut total = 0usize;
            let mut same = 0usize;
            for pair in black_box(&timestamps).windows(2) {
                total += clock(pair[0]).len() + copy_stamp(pair[1]).len();
                same += usize::from(same_day(pair[0], pair[1]));
            }
            black_box((total, same))
        })
    });

    let start_color = Color::from_rgb(0x11, 0x1b, 0x21);
    let end_color = Color::from_rgb(0x25, 0xd3, 0x66);
    assert_eq!(start_color.lerp_to_gamma(end_color, 0.0), start_color);
    assert_eq!(start_color.lerp_to_gamma(end_color, 1.0), end_color);
    group.bench_function("color_gamma_lerp_256", |b| {
        b.iter(|| {
            let mut sum = 0u64;
            for step in 0..256 {
                let blended =
                    black_box(start_color).lerp_to_gamma(black_box(end_color), step as f32 / 255.0);
                sum += u64::from(blended.r) + u64::from(blended.g) + u64::from(blended.b);
            }
            black_box(sum)
        })
    });

    group.finish();
}

fn atom(name: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut bytes = (body.len() as u32 + 8).to_be_bytes().to_vec();
    bytes.extend_from_slice(name);
    bytes.extend_from_slice(body);
    bytes
}

fn be_words(values: &[u32]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.to_be_bytes())
        .collect()
}

fn mp4_track(kind: &[u8; 4], offset: u32, size: u32) -> Vec<u8> {
    let mut hdlr = be_words(&[0, 0]);
    hdlr.extend_from_slice(kind);
    let table = [
        atom(b"stsz", &be_words(&[0, size, 1])),
        atom(b"stsc", &be_words(&[0, 1, 1, 1, 1])),
        atom(b"stco", &be_words(&[0, 1, offset])),
    ]
    .concat();
    let media = [atom(b"hdlr", &hdlr), atom(b"minf", &atom(b"stbl", &table))].concat();
    atom(b"trak", &atom(b"mdia", &media))
}

fn media_scrubbing(c: &mut Criterion) {
    let mut group = c.benchmark_group("media_scrub");

    let ftyp = atom(b"ftyp", b"isom\0\0\0\0");
    let media_payload = vec![0x5Au8; 4096];
    let meta_payload = vec![0x4Du8; 1024];
    let mdat_body = [media_payload.as_slice(), meta_payload.as_slice()].concat();
    let mdat = atom(b"mdat", &mdat_body);
    let media_offset = ftyp.len() as u32 + 8;
    let moov = atom(
        b"moov",
        &[
            atom(b"mvhd", &be_words(&[0, 1234, 5678, 1000, 1])),
            mp4_track(b"vide", media_offset, media_payload.len() as u32),
            mp4_track(
                b"meta",
                media_offset + media_payload.len() as u32,
                meta_payload.len() as u32,
            ),
            atom(b"udta", &atom(b"\xa9xyz", b"+12.3456-065.4321/")),
        ]
        .concat(),
    );
    let mp4_source = [ftyp, mdat, moov, atom(b"meta", b"synthetic device")].concat();
    let mut mp4_probe = Cursor::new(mp4_source.clone());
    assert_eq!(
        scrub_media_metadata(&mut mp4_probe).expect("mp4 scrubs"),
        mp4_source.len() as u64
    );
    group.bench_function("mp4_with_metadata_track", |b| {
        b.iter_batched(
            || Cursor::new(mp4_source.clone()),
            |mut cursor| black_box(scrub_media_metadata(&mut cursor).expect("mp4")),
            BatchSize::SmallInput,
        )
    });

    let samples: Vec<f32> = (0..(voice::RATE / 10) as usize)
        .map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / voice::RATE as f32).sin() * 0.4)
        .collect();
    let ogg_source = voice::encode(&samples).expect("synthetic ogg");
    let mut ogg_probe = Cursor::new(ogg_source.clone());
    assert_eq!(
        scrub_media_metadata(&mut ogg_probe).expect("ogg scrubs"),
        ogg_source.len() as u64
    );
    group.bench_function("ogg_opus_tags_crc", |b| {
        b.iter_batched(
            || Cursor::new(ogg_source.clone()),
            |mut cursor| black_box(scrub_media_metadata(&mut cursor).expect("ogg")),
            BatchSize::SmallInput,
        )
    });

    let riff_chunk = |name: &[u8; 4], body: &[u8]| {
        let mut bytes = name.to_vec();
        bytes.extend_from_slice(&(body.len() as u32).to_le_bytes());
        bytes.extend_from_slice(body);
        bytes
    };
    let wav_body = [
        b"WAVE".to_vec(),
        riff_chunk(b"LIST", &[b's'; 256]),
        riff_chunk(b"data", &[0x11u8; 2048]),
    ]
    .concat();
    let wav_source = riff_chunk(b"RIFF", &wav_body);
    let flac_source = [
        &b"fLaC\0\0\0\x04info\x84\0\0\x10secret_metadata!"[..],
        &[0x22u8; 2048],
    ]
    .concat();
    assert!(scrub_media_metadata(&mut Cursor::new(wav_source.clone())).is_ok());
    assert!(scrub_media_metadata(&mut Cursor::new(flac_source.clone())).is_ok());
    group.bench_function("wav_and_flac_headers", |b| {
        b.iter_batched(
            || {
                (
                    Cursor::new(wav_source.clone()),
                    Cursor::new(flac_source.clone()),
                )
            },
            |(mut wav, mut flac)| {
                let a = scrub_media_metadata(&mut wav).expect("wav");
                let b = scrub_media_metadata(&mut flac).expect("flac");
                black_box((a, b))
            },
            BatchSize::SmallInput,
        )
    });

    group.finish();
}

criterion_group!(
    benches,
    safety_and_formatting,
    parsing_and_themes,
    formatting_helpers,
    media_scrubbing
);
criterion_main!(benches);
