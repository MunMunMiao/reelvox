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
    agent: 192
    chat: 1
    coverViewer: 13
    dsp: 151
    forensics: 68
    inspector: 76
    library: 186
    lyrics: 112
    mcp: 126
    oscilloscope: 38
    peakMeter: 44
    player: 78
    properties: 129
    providers: 101
    settings: 245
    shell: 185
    skills: 95
    spectrogram: 75
    spectrum: 51
    transcode: 181
    ");
}
