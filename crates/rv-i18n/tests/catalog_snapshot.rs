use std::collections::BTreeMap;

#[test]
fn merged_english_catalog_area_counts_snapshot() {
    let catalog: BTreeMap<String, String> = serde_json::from_str(include_str!(concat!(
        env!("OUT_DIR"),
        "/messages/en-US.json"
    )))
    .expect("merged English catalog");
    let mut counts = BTreeMap::<&str, usize>::new();
    for (key, value) in &catalog {
        if key == "$schema" {
            continue;
        }
        assert_eq!(
            rv_i18n::lookup_raw(rv_i18n::Locale::EnUs, key),
            Some(value.as_str())
        );
        let (area, _) = key.split_once('.').expect("area-prefixed key");
        *counts.entry(area).or_default() += 1;
    }
    let counts = counts
        .iter()
        .map(|(area, count)| format!("{area}: {count}"))
        .collect::<Vec<_>>()
        .join("\n");
    insta::assert_snapshot!(counts, @"
    agent: 169
    coverViewer: 10
    inspector: 76
    library: 129
    lyrics: 86
    mcp: 87
    oscilloscope: 38
    peakMeter: 43
    player: 24
    properties: 83
    providers: 77
    settings: 131
    shell: 172
    skills: 44
    spectrogram: 70
    spectrum: 49
    transcode: 82
    ");
}
