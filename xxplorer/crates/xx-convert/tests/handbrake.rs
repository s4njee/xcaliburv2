use std::path::Path;

use xx_convert::{
    AudioCodec, AudioStream, ChapterMode, Codec, Container, Fps, Job, Media, PassMode, Presets,
    Profile, Rate, VideoJob, read_handbrake_presets,
};

#[test]
fn handbrake_export_imports_typed_settings_and_reports_skips() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../spikes/convert/fixtures/handbrake-presets.json");
    let import = read_handbrake_presets(&path).unwrap();
    assert_eq!(import.entries.len(), 4);
    assert_eq!(import.importable(), 3);
    let first = &import.entries[0];
    let video = first.video.as_ref().unwrap();
    assert_eq!(video.codec, Codec::H264);
    assert_eq!(video.container, Container::Mp4);
    assert_eq!(video.fps, Fps::Peak(30));
    assert_eq!(video.rate, Rate::Bitrate(1400));
    assert_eq!(video.passes, PassMode::Turbo);
    assert_eq!(video.encoder_options.profile, Profile::High);
    assert_eq!(video.metadata_options().chapters, ChapterMode::Source);
    assert!(video.extra_options.is_empty());
    let media = Media {
        dimensions: Some((640, 360)),
        ..Media::default()
    };
    assert_eq!(video.geometry().plan(&media).unwrap().storage, (640, 360));

    let input = [
        AudioStream {
            codec: Some("aac".into()),
            ..AudioStream::default()
        },
        AudioStream {
            codec: Some("pcm_s16le".into()),
            ..AudioStream::default()
        },
    ];
    let audio = video.selected_audio(&input);
    assert_eq!(
        audio
            .iter()
            .map(|row| (row.source, row.codec))
            .collect::<Vec<_>>(),
        [
            (0, AudioCodec::Passthrough),
            (0, AudioCodec::Opus),
            (1, AudioCodec::Aac),
        ]
    );
    assert!(
        first
            .notes
            .iter()
            .any(|msg| msg.contains("SubtitleAddForeignAudioSearch"))
    );
    assert!(
        first
            .notes
            .iter()
            .any(|msg| msg.contains("VideoOptionExtra"))
    );
    assert!(
        first
            .notes
            .iter()
            .any(|msg| msg.contains("AudioTrackDRCSlider"))
    );
    assert_eq!(
        import.entries[1].video.as_ref().unwrap().codec,
        Codec::Hevc10
    );
    assert_eq!(
        import.entries[2].video.as_ref().unwrap().codec,
        Codec::Av1Ten
    );
    assert!(
        import.entries[3]
            .notes
            .iter()
            .any(|msg| msg.contains("unsupported VideoEncoder"))
    );

    let mut book = Presets::default();
    book.add("Field Recording", Job::video(VideoJob::default()))
        .unwrap();
    assert_eq!(
        import.append_to(&mut book).unwrap(),
        ["Field Recording (2)", "Field Recording (3)", "AV1 Web",]
    );
    let root = tempfile::tempdir().unwrap();
    let catalog = root.path().join("convert-presets.toml");
    book.save(&catalog).unwrap();
    assert_eq!(Presets::load(&catalog).unwrap(), book);
}
