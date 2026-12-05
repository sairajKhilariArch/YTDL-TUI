//! Every format choice the wizard offers, and the yt-dlp arguments it turns
//! into. The wizard, the size estimate and the queued job all read their
//! meaning from here, so a label never means two different things.

/// Video containers first, then the audio-only formats. An index into this
/// array is the whole answer to "which container?".
pub const CONTAINERS: [&str; 7] = ["MP4", "MKV", "WebM", "MP3", "M4A", "FLAC", "OPUS"];

const EXTENSIONS: [&str; 7] = ["mp4", "mkv", "webm", "mp3", "m4a", "flac", "opus"];

pub const CONTAINER_DESCRIPTIONS: [&str; 7] = [
    "Video with audio, merged into one .mp4. Holds H.264, H.265 and AV1, plays almost anywhere.",
    "Video with audio in one .mkv. Accepts every codec, so it is the safe pick for the best quality.",
    "Video with audio in one .webm. Holds VP9 or AV1 with Opus or Vorbis: the same quality at a smaller size.",
    "Audio only, converted to .mp3 at the bitrate chosen next. Plays everywhere.",
    "Audio only, converted to .m4a (AAC) at the bitrate chosen next. Better than MP3 at the same size.",
    "Audio only, saved as lossless .flac. Large files, nothing thrown away.",
    "Audio only, converted to .opus at the bitrate chosen next. The smallest of the four.",
];

pub const RESOLUTIONS: [&str; 7] = [
    "Best available",
    "2160p (4K)",
    "1440p (2K)",
    "1080p (Full HD)",
    "720p (HD)",
    "480p",
    "360p",
];

const HEIGHTS: [Option<u32>; 7] = [
    None,
    Some(2160),
    Some(1440),
    Some(1080),
    Some(720),
    Some(480),
    Some(360),
];

pub const RESOLUTION_DESCRIPTIONS: [&str; 7] = [
    "Whatever the video offers, up to 8K. The file is as big as the source.",
    "Cap the height at 2160 pixels; anything smaller is taken as it is.",
    "Cap the height at 1440 pixels.",
    "Cap the height at 1080 pixels: the usual balance of sharpness and size.",
    "Cap the height at 720 pixels.",
    "Cap the height at 480 pixels.",
    "Cap the height at 360 pixels: the smallest video files.",
];

pub const BITRATES: [&str; 5] = [
    "Best available",
    "320 kbps",
    "256 kbps",
    "192 kbps",
    "128 kbps",
];

const BITRATE_VALUES: [&str; 5] = ["0", "320K", "256K", "192K", "128K"];

pub const BITRATE_DESCRIPTIONS: [&str; 5] = [
    "Let the encoder pick: the best the source allows.",
    "320 kbps: transparent for most listeners, the largest files.",
    "256 kbps.",
    "192 kbps: good quality at half the size of 320.",
    "128 kbps: the smallest files, audible loss on music.",
];

pub const VIDEO_CODECS: [&str; 5] = ["Any codec", "H.264 (AVC)", "H.265 (HEVC)", "VP9", "AV1"];

const VIDEO_CODEC_FILTERS: [&str; 5] = [
    "",
    "[vcodec^=avc]",
    "[vcodec~='^(hev1|hvc1)']",
    "[vcodec^=vp9]",
    "[vcodec^=av01]",
];

pub const VIDEO_CODEC_DESCRIPTIONS: [&str; 5] = [
    "Take the best the container accepts, whatever the codec.",
    "H.264: the most compatible video codec, a little bigger.",
    "H.265/HEVC: smaller than H.264, but older players refuse it.",
    "VP9: the WebM codec, smaller than H.264 at the same quality.",
    "AV1: the newest and smallest, slow to decode on old hardware.",
];

pub const AUDIO_CODECS: [&str; 5] = ["Any codec", "AAC", "Opus", "MP3", "Vorbis"];

const AUDIO_CODEC_FILTERS: [&str; 5] = [
    "",
    "[acodec^=mp4a]",
    "[acodec^=opus]",
    "[acodec^=mp3]",
    "[acodec^=vorbis]",
];

pub const AUDIO_CODEC_DESCRIPTIONS: [&str; 5] = [
    "Take the best audio the container accepts.",
    "AAC: the default of the MP4 world, plays everywhere.",
    "Opus: the most quality per bit, the default of WebM.",
    "MP3: ancient and everywhere, the weakest of the four.",
    "Vorbis: the older WebM audio codec.",
];

/// Audio-only formats have no video track, so the codec steps do not apply.
pub fn is_audio(container: usize) -> bool {
    container >= 3
}

pub fn extension(container: usize) -> &'static str {
    EXTENSIONS.get(container).copied().unwrap_or("mp4")
}

/// The video codecs the container can actually hold.
pub fn video_codec_options(container: usize) -> Vec<usize> {
    match extension(container) {
        "mp4" => vec![0, 1, 2, 4],
        "webm" => vec![0, 3, 4],
        _ => vec![0, 1, 2, 3, 4],
    }
}

/// The audio codecs the container can actually hold.
pub fn audio_codec_options(container: usize) -> Vec<usize> {
    match extension(container) {
        "mp4" => vec![0, 1, 3],
        "webm" => vec![0, 2, 4],
        _ => vec![0, 1, 2, 3, 4],
    }
}

#[derive(Clone, Copy, Default)]
pub struct Choice {
    pub container: usize,
    pub quality: usize,
    pub vcodec: usize,
    pub acodec: usize,
}

/// What a choice turns into: the `-f` expression, the file extension, and
/// whether the audio is extracted instead of merged.
#[derive(Clone, Debug)]
pub struct Plan {
    pub format: String,
    pub container: &'static str,
    pub audio_format: Option<&'static str>,
    pub bitrate: String,
}

impl Plan {
    /// One line for the screen, for example `MP4 · 1080p (Full HD) · H.264 + AAC`.
    pub fn summary(&self, choice: &Choice) -> String {
        if let Some(audio) = self.audio_format {
            return format!(
                "{} · {}",
                audio.to_ascii_uppercase(),
                BITRATES
                    .get(choice.quality)
                    .copied()
                    .unwrap_or("Best available")
            );
        }
        format!(
            "{} · {} · {} + {}",
            self.container.to_ascii_uppercase(),
            RESOLUTIONS
                .get(choice.quality)
                .copied()
                .unwrap_or("Best available"),
            VIDEO_CODECS
                .get(choice.vcodec)
                .copied()
                .unwrap_or("Any codec"),
            AUDIO_CODECS
                .get(choice.acodec)
                .copied()
                .unwrap_or("Any codec"),
        )
    }
}

pub fn plan(choice: Choice) -> Plan {
    let container = extension(choice.container);

    if is_audio(choice.container) {
        let format = if container == "m4a" {
            "bestaudio[ext=m4a]/bestaudio/best"
        } else {
            "bestaudio/best"
        };
        return Plan {
            format: format.to_string(),
            container,
            audio_format: Some(container),
            bitrate: BITRATE_VALUES
                .get(choice.quality)
                .copied()
                .unwrap_or("0")
                .to_string(),
        };
    }

    let height = HEIGHTS
        .get(choice.quality)
        .copied()
        .flatten()
        .map(|height| format!("[height<={}]", height))
        .unwrap_or_default();
    let video = VIDEO_CODEC_FILTERS
        .get(choice.vcodec)
        .copied()
        .unwrap_or("");
    let audio = AUDIO_CODEC_FILTERS
        .get(choice.acodec)
        .copied()
        .unwrap_or("");
    // Prefer tracks already in the wanted container, so the merge needs no
    // remux; then allow any codec the filters permit; then settle for the best
    // single file, which still beats failing because of a filter.
    let (native_video, native_audio) = match container {
        "mp4" => ("[ext=mp4]", "[ext=m4a]"),
        "webm" => ("[ext=webm]", "[ext=webm]"),
        _ => ("", ""),
    };

    Plan {
        format: format!(
            "bestvideo{native_video}{height}{video}+bestaudio{native_audio}{audio}/bestvideo{height}{video}+bestaudio{audio}/best{height}/best"
        ),
        container,
        audio_format: None,
        bitrate: "0".to_string(),
    }
}
